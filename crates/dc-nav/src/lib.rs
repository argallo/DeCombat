//! A navigation grid for a player-sized body (BOT-93), sans-IO: a lattice of positions a player cylinder can stand on,
//! grown step by step from the places seeded (a bot's spawns, the co-op AI's positions), every link checked against
//! the loaded collision world (`dc-sim`: the body's own cylinder is the probe), A* over it with the path pulled
//! straight where the way is clear. Shared by the bots (`dc-botclient`, whose greedy way-finder stays the fallback
//! where the grid does not reach yet) and the server's co-op AI (`dc-dserver`, FT-6). A DeCombat behaviour, no 2009
//! rule.
// DC-DEFAULT: BOT-93 (proposed); FT-6 (proposed)

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use dc_sim::{Collider, CollisionWorld, ConvexVolume, Cylinder, MovementParams, V3};

pub mod follow;
pub mod testworld;

/// Lattice step, units.
// DC-DEFAULT: BOT-93 (proposed) 48 units (a body is 32 wide)
pub const STEP: f32 = 48.0;

/// BOT-282: how near (flat, and in height) a partial way's end or the goal a node's queued gap jumps are tried at
/// once ([`NavGrid::leap_near`]).
// DC-DEFAULT: BOT-282 (proposed) 3 lattice steps, 2 steps up or down
pub const LEAP_NEAR: f32 = 3.0 * STEP;
pub const LEAP_NEAR_RISE: f32 = 2.0 * STEP_UP;
/// How high a link may climb (the mover's step height, MOVEMENT_2009.md §2 STEP_HEIGHT 30).
pub const STEP_UP: f32 = 30.0;
/// How far a link may drop (a walk down stairs or a ledge the mover takes without harm).
// DC-DEFAULT: BOT-93 (proposed) 96 units
pub const STEP_DOWN: f32 = 96.0;
/// The highest walk off an edge a link takes (falls up to 300 do no damage, DSV-76).
// DC-DEFAULT: BOT-119 (proposed) 200 units
pub const FALL_DROP: f32 = 200.0;
/// BOT-184: the highest walk off an edge [`NavGrid::reach_down`] links toward a goal no node stands near (falls up to
/// 300 do no damage, DSV-76): Warhead's Spy Hunt case in the pit under the walk at 2920 is reached by a drop of 287
/// and no other way. Only toward such a goal: as a way of every grid (tried in the growth, first or last) the deep
/// falls changed the ways the walks of other maps take, and walks on Waverider, Rattlesnake and Two Towers ended
/// short or in the water.
// DC-DEFAULT: BOT-184 (proposed) 290 units
pub const DEEP_DROP: f32 = 290.0;
/// BOT-184: how far (flat) from the goal the nodes [`NavGrid::reach_down`] tries its deep falls from lie.
// DC-DEFAULT: BOT-184 (proposed) 720 units (fifteen lattice steps)
pub const REACH_DOWN_NEAR: f32 = 720.0;
/// The extra path cost of a fall of more than [`STEP_DOWN`].
// DC-DEFAULT: BOT-119 (proposed) 300 units
pub const FALL_COST: f32 = 300.0;
/// Sub-step of the stairway check: shorter than a stair's tread, so each sub-step rises at most one riser.
// DC-DEFAULT: BOT-112 (proposed) 8 units
pub const CLIMB_SUB: f32 = 8.0;
/// The most a stairway link may rise over one lattice step (a steeper way is a wall or a ladder).
// DC-DEFAULT: BOT-112 (proposed) 60 units over 48
pub const CLIMB_MAX: f32 = 60.0;
/// A waypoint counts as reached within this flat distance.
pub const REACHED: f32 = 28.0;
/// Probes per `expand` call (one call per session tick keeps the grid growing without stalling the bot).
// DC-DEFAULT: BOT-93 (proposed) 24
pub const BUDGET: usize = 24;
/// The eight lattice directions.
const DIRS: [(i32, i32); 8] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
];

type Key = (i32, i32, i32);

fn key_of(p: V3) -> Key {
    (
        (p.x / STEP).round() as i32,
        (p.y / STEP_UP).round() as i32,
        (p.z / STEP).round() as i32,
    )
}

/// BOT-197: the key of end `j` of ladder `i` when its lattice key is held by another place: outside the lattice
/// (no place of the world has a key this far out), one per ladder end.
fn ladder_key(i: usize, j: usize) -> Key {
    (i32::MIN, (i * 2 + j) as i32, i32::MIN)
}

fn flat(a: V3, b: V3) -> f32 {
    ((a.x - b.x).powi(2) + (a.z - b.z).powi(2)).sqrt()
}

fn dist(a: V3, b: V3) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)).sqrt()
}

/// The highest ledge a link jumps up onto: the body's jump rises 330^2 / (2 * 1100) = 49.5 units (dc-sim
/// `MovementParams` jump speed and gravity) and the mover's step (30) takes it onto an edge it reaches; a standing
/// jump against Two Towers' bars (48 and 57 above the floors on either side) gets the body onto them (MEASURED,
/// `nav_rom`). BOT-139: a running jump gets it onto Overdose's spawn-hall ledges, 64 above the floor (MEASURED,
/// `nav_rom`): the hall had no way out on the grid. BOT-141: a standing jump against a box face gets the body onto a
/// box 80 high, not 82 (MEASURED, dc-sim mover, `nav_rom`); Warhead's crate in front of the walk to a Spy Hunt
/// case is 69..70 high.
// DC-DEFAULT: BOT-132 (proposed) 58 units; BOT-139 (proposed) 66 units; BOT-141 (proposed) 76 units
pub const JUMP_RISE: f32 = 76.0;
/// BOT-141: a walk off an edge lands only where the body has room: floor within [`JUMP_ROOM`] under its bottom at
/// three of the four places half a body radius beside its centre (a wall or a crate there counts). On a railing top
/// 12 units wide (Gray Hammer, the grid now reaching the walk above it) the body stood on its rim and every way off
/// it failed.
// DC-DEFAULT: BOT-141 (proposed) a step (30 units: stairs beside the landing)
pub const JUMP_ROOM: f32 = STEP_UP;
/// The extra path cost of a link that takes a jump or a ladder.
// DC-DEFAULT: BOT-132 (proposed) 96 units
pub const JUMP_COST: f32 = 96.0;

/// BOT-139: how far the run of a jump reaches (the bots' jump test runs the flight and landing for 1.0 s at the run
/// speed of 285 units/s, BOT-134) and at how many places beyond the landing the grid tests it for danger.
// DC-DEFAULT: BOT-139 (proposed) 285 units, 4 places
pub const JUMP_RUN: f32 = 285.0;
pub const JUMP_RUN_SAMPLES: u32 = 4;

/// BOT-273: a gap jump (a running jump over a gap in the floor, landing no higher than a step above the take-off)
/// lands at most this many lattice steps from its take-off node. A running jump at the rifle's speed (219 units/s)
/// flies 0.6 s, 131 units, and the body rests on either rim by its half width: a gap of about 160 at most, with the
/// take-off node up to a lattice step short of the near rim and the landing node a step past the far one.
// DC-DEFAULT: BOT-273 (proposed) 5 lattice steps (240 units)
pub const LEAP_STEPS: i32 = 5;
/// BOT-273: the follower jumps when the floor ends this near ahead of its centre (its jump at the rim).
// DC-DEFAULT: BOT-273 (proposed) 12 units
pub const LEAP_EDGE: f32 = 12.0;
/// BOT-273: the take-offs the grid's test of a gap jump must land from, each: the floor's end this near ahead of the
/// body's centre (negative: behind it, the body over the rim by less than its half width, 16). The follower asks
/// every 50 ms (11 units at run speed) and jumps once the rim lies within [`LEAP_EDGE`]; the jump is taken at the
/// mover's next step (up to 4 units on), so its take-off lies anywhere between these. A gap only one of them clears
/// is no way (with one take-off at 12 a follower fell short into Two Towers' water).
// DC-DEFAULT: BOT-273 (proposed) 12 and -3 units
pub const LEAP_TAKEOFFS: [f32; 2] = [LEAP_EDGE, -3.0];
/// BOT-273: the grid's test of a gap jump also runs it toward places this far to either side of the landing node (the
/// follower's heading at the rim differs by a few degrees): a landing on a beam narrower than that is no way (a
/// follower fell off a pipe on Gray Hammer it leapt onto at a slant).
// DC-DEFAULT: BOT-273 (proposed) 6 units
pub const LEAP_SIDES: [f32; 3] = [0.0, 6.0, -6.0];
/// BOT-273: how far above its take-off node a body on a gap jump's leg may be (the flight's top, about 50).
pub const LEAP_RISE: f32 = 60.0;
/// BOT-273: how far below its take-off node a body on a gap jump's leg may be (a body lower down is not at the rim
/// but on a lower floor or sliding off a slope: the session's walk guard keeps it; on Two Towers a body 20 below the
/// take-off walked unguarded into the water).
pub const LEAP_LOW: f32 = 8.0;
/// BOT-273: the speed penalty the grid's test of a gap jump runs the body at (the bots' rifle, 0.23: run speed 219),
/// and how long the run lasts at most (from rest at the take-off node: the run-up, the flight, the landing).
// DC-DEFAULT: BOT-273 (proposed) 0.25, 2.5 s (a run-up of 72, a gap jump of 5 lattice steps: 1.5 s at run speed)
pub const LEAP_PENALTY: f32 = 0.25;
pub const LEAP_SECS: f32 = 2.5;
/// BOT-273: the run-up of the grid's test of a gap jump: the body starts from rest this far behind the take-off node
/// (where the floor there is level with it; the follower comes along its way).
// DC-DEFAULT: BOT-273 (proposed) 72 units (a lattice step and a half)
pub const LEAP_RUNUP: f32 = STEP * 1.5;
/// BOT-273: the body down on the far side of a gap jump has made it once it walks this near the landing node.
// DC-DEFAULT: BOT-273 (proposed) 16 units
pub const LEAP_REACHED: f32 = 16.0;
/// BOT-273: how far beside the lattice line a gap jump's landing is tried (units, in this order).
// DC-DEFAULT: BOT-273 (proposed) 0, 16 to either side
pub const LEAP_ASIDE: [f32; 3] = [0.0, 16.0, -16.0];
/// BOT-278: a gap jump the body makes only with the knife in hand (a melee weapon's `MovePenalty` is 0: run speed 285
/// against the rifle's 219): tried where the rifle-speed test of BOT-273 fails, with the same proof (every take-off of
/// the follower's spread, the side margin, a survivable fall short of it) at this penalty. Its link carries a flag: a
/// way takes it only for a grid whose body can draw a knife ([`NavGrid::set_knife`]); people cross Overdose's pit to
/// room 2's lock box with the knife out.
// DC-DEFAULT: BOT-278 (proposed) penalty 0 (the knife row's)
pub const KNIFE_LEAP_PENALTY: f32 = 0.0;
/// BOT-139: a partial search whose goal node lies far from its goal looks at no more places than this in all.
// DC-DEFAULT: BOT-139 (proposed) 3000 places
pub const FAR_CLOSED: usize = 3000;

/// BOT-145: a refused top takes the tops beside it along the same ledge with it, this far (flat) and a step in height.
// DC-DEFAULT: BOT-145 (proposed) 72 units (a lattice step and a half)
pub const REFUSE_NEAR: f32 = STEP * 1.5;

/// Two standing places this close in height are level (BOT-132's low-ceiling walk).
// DC-DEFAULT: BOT-132 (proposed) 2 units
pub const LEVEL: f32 = 2.0;

/// How much wider than the body the kill volumes are kept off a node (a strafe or a push along the edge of one
/// stays out of it).
// DC-DEFAULT: BOT-131 (proposed) 16 units, the body's half width
pub const KILL_MARGIN: f32 = 16.0;

/// How far to the side a place is tried for a body that does not fit where it stands (BOT-131).
// DC-DEFAULT: BOT-131 (proposed) 4 and 8 units
pub const SEED_NUDGE: [f32; 2] = [4.0, 8.0];

/// A drop the greedy way-finder does not walk off (higher drops hurt or kill).
// DC-DEFAULT: BOT-111 (proposed) 300 units
pub const DEADLY_DROP: f32 = 300.0;

/// BOT-159: the highest fall a bot takes to get off a small island of the grid (a pit, a deck it spawned or fell on).
/// The server's fall damage (DSV-76 defaults) is none up to 300 and 200 x (h - 300) / 400 above, so a fall of 400
/// costs 50 health: a price worth paying over a whole match in a pit.
// DC-DEFAULT: BOT-159 (proposed) 400 units
pub const ESCAPE_DROP: f32 = 400.0;

/// BOT-189: the probes a scratch grid seeded at a landing may spend before [`NavGrid::dead_end`] calls the landing open
/// (a floor that goes on). Measured on the ROM: the dead ends below grow shut within 670..2100 probes (3..19 nodes),
/// open floors are still growing at 2000 (Two Towers, Rattlesnake, Snow Valley); one probe costs a few microseconds.
// DC-DEFAULT: BOT-189 (proposed) 3000 probes
pub const DEAD_END_PROBES: u64 = 3000;

/// BOT-154: how far inside a ladder's span its end's standing floor may lie: below its top (the body climbs until its
/// feet are at the top and steps down onto the floor) and above its bottom (a volume that reaches into the floor slab).
/// Was 40 below the top and 30 above the bottom: Snow Valley's ladders up from the cellar under S&D site A end 41
/// above the floor they lead to under a low ceiling, and its roof ladders reach 32 into the roof, so none was a way
/// and the attackers had no way to the site but a loop of 11700 units.
// DC-DEFAULT: BOT-154 (proposed)
pub const LADDER_END: f32 = 64.0;
/// BOT-176: how much farther out a ladder's top is tried when the place a body's width beyond the ladder stands over
/// the shaft (a hatch that opens wider than the ladder): half a lattice step.
// DC-DEFAULT: BOT-176 (proposed)
pub const LADDER_OUT: f32 = STEP * 0.5;

/// Whether a body (half extents `dims`) at `p` is in danger: in a kill volume, above one (nothing but a kill volume
/// or the void below), above a drop of more than [`DEADLY_DROP`], or with its centre over a gap that deep (BOT-131).
/// The greedy way-finder's probes that end in danger count as no progress, so it turns away from water and ledges.
// DC-DEFAULT: BOT-111 (proposed)
pub fn in_danger(
    world: &CollisionWorld,
    kill: &[ConvexVolume],
    dims: [f32; 3],
    p: [f32; 3],
) -> bool {
    let shape = Cylinder::from_dims(V3::new(dims[0], dims[1], dims[2]));
    let at = V3::new(p[0], p[1], p[2]);
    let low = V3::new(p[0], p[1] - 4000.0, p[2]);
    let Some(h) = world.sweep(&shape, at, low) else {
        return true;
    };
    let landing = at + (low - at) * h.t;
    // BOT-131: or the body's centre is over a gap the body's edges still rest on (a crack it slips into)
    let deep = V3::new(p[0], p[1] - dims[1] - DEADLY_DROP, p[2]);
    at.y - landing.y > DEADLY_DROP
        || world.ray(at, deep).is_none_or(|h| h.t >= 0.999)
        || kill
            .iter()
            .any(|k| k.touches(&shape, at) || k.touches(&shape, landing))
}

#[derive(Debug, Clone)]
struct Node {
    pos: V3,
    links: Vec<Key>,
    expanded: bool,
}

/// BOT-225: a leave goal given up leaves out the nodes this near it (flat) for the next one.
// DC-DEFAULT: BOT-225 (proposed)
pub const CLEAR_SKIP: f32 = 96.0;

/// The grid of one world for one body size.
pub struct NavGrid {
    world: Arc<CollisionWorld>,
    shape: Cylinder,
    dims: [f32; 3],
    /// BOT-111: the kill volumes the server created; no node stands where the body touches one.
    kill: Vec<ConvexVolume>,
    /// BOT-154: the volumes that hurt (not kill): nodes may stand in them, only a way out of one passes them.
    hazard: Vec<ConvexVolume>,
    /// BOT-131: the body widened by [`KILL_MARGIN`], the shape the kill volumes are tested with.
    kill_shape: Cylinder,
    /// BOT-132: the links that take a jump up (from, to), and whether the last step probed was one.
    jumps: HashSet<(Key, Key)>,
    last_jump: bool,
    /// BOT-273: the links that take a gap jump (from, to).
    leaps: HashSet<(Key, Key)>,
    /// BOT-278: of those, the ones made only with the knife in hand, and whether ways may take them.
    knife_leaps: HashSet<(Key, Key)>,
    knife: bool,
    /// BOT-273: gap jumps are sought (off for [`Self::dead_end`]'s small grids: a dead end is a part with no walk off,
    /// and the jumps' probes would spend its budget before the part closes).
    leaping: bool,
    /// BOT-273: the grid's build option for a follower that jumps gaps ([`Self::with_gap_jumps`]); off unless the
    /// caller asks.
    gap_jumps: bool,
    /// BOT-273: the gap jumps to try (node, lattice direction) once the frontier is grown.
    leap_queue: VecDeque<(Key, i32, i32)>,
    /// BOT-132: the ladders' foot and top places (and, once they joined the grid, the keys of the nodes that stand for
    /// the two ends, BOT-197), and the ladder links.
    ladders: Vec<(V3, V3, Option<[Key; 2]>)>,
    climbs: HashSet<(Key, Key)>,
    nodes: HashMap<Key, Node>,
    frontier: VecDeque<Key>,
    pub probes: u64,
    /// BOT-118: the cosine of the steepest floor the mover stands on (`MovementParams::standable_cos`).
    standable: f32,
    /// BOT-119: the first place seeded (the bot's spawn), a count of the grid's changes, and the nodes from which
    /// a way leads back to that place as of a change count (the others are pits: a drop leads in, nothing out).
    home: Option<Key>,
    changes: u64,
    escape: Option<(u64, HashSet<Key>)>,
    /// BOT-119's pit rule is on (the bots); off for a grid seeded at many places (the server's co-op AI, FT-S11).
    pits: bool,
    /// BOT-185's corner rule is on (the bots); off for the server's co-op AI (BOT-188).
    corners: bool,
    /// The last search did not reach its goal and every node reachable from its start is grown: no way leads there on
    /// this world (FT-S11).
    closed: bool,
    /// BOT-139: the frontier places the last partial search (a follower's [`Self::route`]) reached from its start,
    /// with the way's cost to each, and the goal it searched for: growth toward that goal grows the one of them with
    /// the least way plus straight distance to the goal first.
    reach: HashMap<Key, f32>,
    reach_to: Option<V3>,
    /// BOT-139: those places by way cost plus straight distance to the goal (least first; stale entries skipped).
    reach_heap: BinaryHeap<Open>,
    /// BOT-189: the verdicts of [`Self::dead_end`] by the key of the place asked about.
    dead_ends: std::sync::Mutex<HashMap<Key, bool>>,
}

#[derive(Copy, Clone, PartialEq)]
struct Open {
    f: f32,
    key: Key,
}

impl Eq for Open {}

impl Ord for Open {
    fn cmp(&self, o: &Self) -> Ordering {
        o.f.total_cmp(&self.f)
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl NavGrid {
    pub fn new(world: Arc<CollisionWorld>, dims: [f32; 3]) -> Self {
        NavGrid {
            world,
            shape: Cylinder::from_dims(V3::new(dims[0], dims[1], dims[2])),
            dims,
            kill: Vec::new(),
            hazard: Vec::new(),
            kill_shape: Cylinder::from_dims(V3::new(
                dims[0] + KILL_MARGIN,
                dims[1],
                dims[2] + KILL_MARGIN,
            )),
            jumps: HashSet::new(),
            last_jump: false,
            leaps: HashSet::new(),
            knife_leaps: HashSet::new(),
            knife: false,
            leaping: true,
            gap_jumps: false,
            leap_queue: VecDeque::new(),
            ladders: Vec::new(),
            climbs: HashSet::new(),
            nodes: HashMap::new(),
            frontier: VecDeque::new(),
            probes: 0,
            standable: MovementParams::default().standable_cos,
            home: None,
            changes: 0,
            escape: None,
            pits: true,
            corners: true,
            closed: false,
            reach: HashMap::new(),
            reach_to: None,
            reach_heap: BinaryHeap::new(),
            dead_ends: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// The grid without BOT-119's pit rule: no node counts as a pit (a grid seeded at many places, where the first one
    /// is no home every way must lead back to), and no plan pays for finding them.
    // DC-DEFAULT: FT-S11 (proposed)
    pub fn without_pits(mut self) -> Self {
        self.pits = false;
        self.escape = None;
        self
    }

    /// BOT-273: the grid with gap jumps (links over a gap the movement code clears with a running jump). Only for a
    /// follower that takes them (the bots' `Follower::stuck` jumps at the rim); a walker that does not jump walks such
    /// a link off the rim (the server's co-op AI stood stuck in a pit on a ROM world).
    pub fn with_gap_jumps(mut self) -> Self {
        self.gap_jumps = true;
        self
    }

    /// The grid without BOT-185's corner rule ([`Self::room_up`] passes every step): the server's co-op AI walks
    /// steps onto narrow tops the rule refuses, and without those links it got stuck (BOT-188).
    // DC-DEFAULT: BOT-188 (proposed)
    pub fn without_corner_rule(mut self) -> Self {
        self.corners = false;
        self
    }

    /// The grid with the kill volumes it keeps its nodes out of (BOT-111).
    // DC-DEFAULT: BOT-111 (proposed) the bots' grid has no node where the standing body touches a kill volume the
    // server created, so a route never leads into one (water, a fall, a pit); the server kills every client in them
    pub fn with_kill_volumes(mut self, kill: Vec<ConvexVolume>) -> Self {
        self.kill = kill;
        self
    }

    /// BOT-154: the grid with the volumes that hurt a player inside (BOT-143's hazard volumes). Unlike a kill volume
    /// such a volume has nodes: a bot that fell into one finds its way out over the grid; a way that starts outside
    /// one never steps into it. Before, they were kill volumes to the
    /// grid: Warhead's lower floor lies in a poison volume, a bot that fell in had no node under it, paced on the
    /// greedy way-finder and got out only after the third watchdog kick (5 to 19 stuck episodes per room).
    // DC-DEFAULT: BOT-154 (proposed)
    pub fn with_hazard_volumes(mut self, hazard: Vec<ConvexVolume>) -> Self {
        self.hazard = hazard;
        self
    }

    /// BOT-154: whether the standing body at `p` touches a hazard volume.
    fn in_hazard(&self, p: V3) -> bool {
        self.hazard.iter().any(|v| v.touches(&self.shape, p))
    }

    /// The half extents of the body the grid was grown for.
    pub fn dims(&self) -> [f32; 3] {
        self.dims
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// The standing position at the flat place of `p`, between `p.y + STEP_UP` and `p.y - STEP_DOWN`, when the
    /// body fits there. The search starts at `p.y` (then half a step lower) where the body does not fit at
    /// `p.y + STEP_UP`: a way down under a low ceiling (stairs under a bridge).
    // DC-DEFAULT: BOT-112 (proposed) the lower starts
    fn stand(&mut self, p: V3) -> Option<V3> {
        let bottom = V3::new(p.x, p.y - STEP_DOWN, p.z);
        self.probes += 1;
        let top = [STEP_UP, 0.0, -STEP_UP * 0.5]
            .into_iter()
            .map(|up| V3::new(p.x, p.y + up, p.z))
            .find(|t| !self.world.overlaps(&self.shape, *t))?;
        let hit = self.world.sweep(&self.shape, top, bottom)?;
        // BOT-118: no place on a slope the mover slides down (it is no ground to it: no walking, no jump)
        if hit.face_normal.y < self.standable {
            return None;
        }
        let y = top.y + (bottom.y - top.y) * hit.t;
        let at = V3::new(p.x, y, p.z);
        if self.kill.iter().any(|v| v.touches(&self.kill_shape, at)) {
            return None;
        }
        // BOT-131: the body's centre stands over floor at most a deadly drop below (a place on the edge of a ramp or
        // a ledge over water carries the body on its side only, and a step aside drops it into the kill volume)
        let deep = V3::new(at.x, at.y - self.dims[1] - DEADLY_DROP, at.z);
        if self.world.ray(at, deep).is_none_or(|h| h.t >= 0.999) {
            return None;
        }
        (!self.world.overlaps(&self.shape, at)).then_some(at)
    }

    /// Whether the body walks from `a` to `b` (both standing positions): the raised cylinder sweeps free.
    fn walkable(&mut self, a: V3, b: V3) -> bool {
        // BOT-132: on a level way under a ceiling lower than the half-raised body (Two Towers' bars under a beam)
        // the body raised by one unit sweeps instead
        self.lifted_clear(a, b, STEP_UP * 0.5)
            || ((a.y - b.y).abs() <= LEVEL && self.lifted_clear(a, b, 1.0))
    }

    /// Whether the cylinder raised by `up` sweeps free from `a` to `b` (each end unraised where the raised body
    /// does not fit).
    fn lifted_clear(&mut self, a: V3, b: V3, up: f32) -> bool {
        let lift = |p: V3| V3::new(p.x, p.y + up, p.z);
        self.probes += 1;
        let (ra, rb) = (lift(a), lift(b));
        let from = if self.world.overlaps(&self.shape, ra) {
            a
        } else {
            ra
        };
        let to = if self.world.overlaps(&self.shape, rb) {
            b
        } else {
            rb
        };
        self.world
            .sweep(&self.shape, from, to)
            .is_none_or(|h| h.t >= 0.999)
    }

    /// A stairway the lattice step misses (it rises more than [`STEP_UP`] over one [`STEP`]): from the standing
    /// position `a` toward the flat place of `q` in sub-steps of [`CLIMB_SUB`] units, each a standing place at most
    /// [`STEP_UP`] above the last (no drop) that the body raised by [`STEP_UP`] reaches; the end when the way rose
    /// more than [`STEP_UP`] and at most [`CLIMB_MAX`] in all.
    // DC-DEFAULT: BOT-112 (proposed)
    fn climb(&mut self, a: V3, q: V3) -> Option<V3> {
        let n = (flat(a, q) / CLIMB_SUB).ceil().max(1.0) as u32;
        let mut cur = a;
        for k in 1..=n {
            let t = k as f32 / n as f32;
            let p = V3::new(a.x + (q.x - a.x) * t, cur.y, a.z + (q.z - a.z) * t);
            let s = self.stand(p)?;
            if s.y < cur.y - 1.0 || !self.lifted_clear(cur, s, STEP_UP) {
                return None;
            }
            cur = s;
        }
        let rise = cur.y - a.y;
        (rise > STEP_UP && rise <= CLIMB_MAX).then_some(cur)
    }

    /// The standing place at the flat place of `q` the body walks to from the node `k` at `from`: the flat step (or
    /// a drop of at most [`STEP_DOWN`]), else a stairway up, else a stairway down (the lower place climbs back up to
    /// this one; the straight sweep meets the stair edges).
    // DC-DEFAULT: BOT-112 (proposed) stairways
    fn step_to(&mut self, from: V3, k: Key, q: V3) -> Option<V3> {
        let below = self.stand(q).filter(|at| key_of(*at) != k);
        // BOT-131: and the body finds floor halfway (a crack or a gap over water between two floors is no step)
        if let Some(at) = below.filter(|at| {
            self.walkable(from, *at) && self.floor_between(from, *at) && self.room_up(from, *at)
        }) {
            return Some(at);
        }
        if let Some(at) = self.climb(from, q) {
            return Some(at);
        }
        if let Some(at) =
            below.filter(|at| from.y - at.y > STEP_UP && self.climb(*at, from).is_some())
        {
            return Some(at);
        }
        if let Some(at) = self.walk_off(from, q).filter(|at| key_of(*at) != k) {
            return Some(at);
        }
        // BOT-132: else a jump up onto a ledge the stairway check cannot climb
        let at = self.jump_up(from, q).filter(|at| key_of(*at) != k)?;
        self.last_jump = true;
        Some(at)
    }

    /// BOT-132: the standing place at the flat place of `q` more than [`STEP_UP`] and at most [`JUMP_RISE`] above the
    /// standing place `from` that the body reaches with a jump: it fits raised over `from` by the rise and one unit
    /// more, moves level from there to above the place (at most two lattice steps away: a node known at the key), and stands there
    /// (standable floor, out of the kill volumes, the body fitting); the floor halfway lies at the foot or at the top
    /// (one ledge: stairs are the stairway check's). A bar or a ledge higher than a step and lower than a jump
    /// (Two Towers' bars between the two halves of the ground floor, 48 above it) was no link, so the grid of one
    /// team's half never reached the other's.
    // DC-DEFAULT: BOT-132 (proposed)
    fn jump_up(&mut self, from: V3, q: V3) -> Option<V3> {
        // BOT-141: the sweep down to the ledge starts at the highest free place over it, a quarter step at a time
        // (with jumps up to 76 the place at the full height lay in Two Towers' low beam over the bars, and the bars
        // were no longer jumped onto)
        let mut top = V3::new(q.x, from.y + JUMP_RISE + 1.0, q.z);
        loop {
            self.probes += 1;
            if !self.world.overlaps(&self.shape, top) {
                break;
            }
            top.y -= STEP_UP * 0.25;
            if top.y <= from.y + STEP_UP + 1.0 {
                return None;
            }
        }
        let low = V3::new(q.x, from.y + STEP_UP, q.z);
        let hit = self.world.sweep(&self.shape, top, low)?;
        if hit.face_normal.y < self.standable {
            return None;
        }
        let at = top + (low - top) * hit.t;
        let rise = at.y - from.y;
        if rise <= STEP_UP + 1.0
            || self.world.overlaps(&self.shape, at)
            || self.kill.iter().any(|v| v.touches(&self.kill_shape, at))
        {
            return None;
        }
        let up = V3::new(from.x, from.y + rise + 1.0, from.z);
        if flat(from, at) > STEP * 2.0
            || self.world.overlaps(&self.shape, up)
            || !self.lifted_clear(from, at, rise + 1.0)
        {
            return None;
        }
        // one ledge, not a flight of stairs (those are the stairway check's): the floor halfway lies at the foot or
        // at the top
        let m = (from + at) * 0.5;
        let (mt, ml) = (
            V3::new(m.x, at.y + 1.0, m.z),
            V3::new(m.x, from.y - STEP_DOWN, m.z),
        );
        self.probes += 1;
        let hit = self.world.sweep(&self.shape, mt, ml)?;
        let mid = mt.y + (ml.y - mt.y) * hit.t;
        if !(mid <= from.y + 2.0 || mid >= at.y - 2.0) {
            return None;
        }
        // BOT-139: the bot takes a jump only when the run of its flight and landing stays out of danger (BOT-134);
        // a jump the bot never takes is no way: the places along the run beyond the landing are tested the same way
        // (straight on along the link, at the height of the landing)
        let d = flat(from, at).max(1.0);
        let (ux, uz) = ((at.x - from.x) / d, (at.z - from.z) / d);
        for k in 1..=JUMP_RUN_SAMPLES {
            let r = (JUMP_RUN - d).max(0.0) * k as f32 / JUMP_RUN_SAMPLES as f32;
            let p = [at.x + ux * r, at.y, at.z + uz * r];
            self.probes += 1;
            if in_danger(&self.world, &self.kill, self.dims, p) {
                return None;
            }
        }
        Some(at)
    }

    /// BOT-141: whether the body standing at `at` has floor within [`JUMP_ROOM`] under its bottom at three of the four
    /// places half a body radius beside its centre (not a railing top or a post it stands on with its rim).
    fn has_room(&mut self, at: V3) -> bool {
        let h = self.dims[0] * 0.5;
        let low = self.dims[1] + JUMP_ROOM;
        // (a place inside a wall or a crate beside the body counts as room: the body leans on it)
        let point = Cylinder::from_dims(V3::new(0.5, 0.5, 0.5));
        let mut hits = 0;
        for (dx, dz) in [(h, 0.0), (-h, 0.0), (0.0, h), (0.0, -h)] {
            self.probes += 1;
            let p = V3::new(at.x + dx, at.y, at.z + dz);
            if self.world.overlaps(&point, p)
                || self
                    .world
                    .ray(p, V3::new(p.x, at.y - low, p.z))
                    .is_some_and(|r| r.t < 1.0)
            {
                hits += 1;
            }
        }
        hits >= 3
    }

    /// BOT-185: whether a walk step from the standing place `a` up onto `b` (higher by more than [`LEVEL`]) ends where
    /// the body has room ([`Self::has_room`]): not on a crate's corner it stands on with a sliver of its rim. Stepping
    /// onto such a corner, the body went on past it and fell (Overdose: a crate stack outside team 2's spawn hall, a
    /// step of 15 from one crate onto the corner of the next; the bots fell back to the floor and jumped again, up to
    /// 18 jumps in 30 s, under the other team's ledge).
    // DC-DEFAULT: BOT-185 (proposed)
    fn room_up(&mut self, a: V3, b: V3) -> bool {
        !self.corners || b.y - a.y <= LEVEL || self.has_room(b)
    }

    /// BOT-119: the place the body lands on when it walks off an edge from the standing place `from` toward the flat
    /// place of `q`: the raised body moves level to above `q`, then falls freely to a standing place more than
    /// [`STEP_UP`] and at most [`FALL_DROP`] lower (out of kill volumes, on standable floor). The straight sweep of
    /// [`Self::walkable`] meets the edge of a box or a ledge, so before no link led off one: a bot on a crate top had
    /// no way down on the grid.
    // DC-DEFAULT: BOT-119 (proposed)
    fn walk_off(&mut self, from: V3, q: V3) -> Option<V3> {
        self.walk_off_by(from, q, FALL_DROP)
    }

    /// [`Self::walk_off`] with a fall of at most `max` (BOT-184: [`DEEP_DROP`]).
    fn walk_off_by(&mut self, from: V3, q: V3, max: f32) -> Option<V3> {
        let over = V3::new(q.x, from.y, q.z);
        if !self.lifted_clear(from, over, STEP_UP * 0.5) || self.world.overlaps(&self.shape, over) {
            return None;
        }
        self.probes += 1;
        let low = V3::new(q.x, from.y - max, q.z);
        let hit = self.world.sweep(&self.shape, over, low)?;
        if hit.face_normal.y < self.standable {
            return None;
        }
        let at = over + (low - over) * hit.t;
        if from.y - at.y <= STEP_UP
            || self.world.overlaps(&self.shape, at)
            || self.kill.iter().any(|v| v.touches(&self.kill_shape, at))
            || !self.has_room(at)
            || !self.no_ditch(from, at)
        {
            return None;
        }
        Some(at)
    }

    /// BOT-141: whether the floor halfway between the edge `from` and the landing `at` of a walk off lies no more than
    /// a step below the landing (a body walking off over a ditch falls into it, not onto the far side: a drop across
    /// a ditch 105 deep at a pillar base on Waverider's lower deck kept a bot jumping there until every way was
    /// given up).
    fn no_ditch(&mut self, from: V3, at: V3) -> bool {
        let m = (from + at) * 0.5;
        let top = V3::new(m.x, from.y, m.z);
        let low = V3::new(m.x, at.y - STEP_UP, m.z);
        self.probes += 1;
        self.world.overlaps(&self.shape, top)
            || self
                .world
                .sweep(&self.shape, top, low)
                .is_some_and(|h| h.t < 0.999)
    }

    /// BOT-273: the landing of a gap jump from the standing place `from` along the lattice direction (`dx`, `dz`):
    /// where the body fits a lattice step ahead at its height and finds no floor within [`STEP_DOWN`] below (a gap,
    /// not a wall), the nearest standing place 2..=[`LEAP_STEPS`] lattice steps on at most [`STEP_UP`] above
    /// `from`, with room for the body ([`Self::has_room`]), that the movement code's run from rest at `from` reaches
    /// with a jump at the rim ([`Self::leap_run`]). Before, the grid had walks, drops and jumps up only: a strip whose
    /// floor has a pit across it (Overdose's upper walk by the lift rooms) ended at the pit, which people jump.
    // DC-DEFAULT: BOT-273 (proposed)
    fn leap(&mut self, from: V3, dx: i32, dz: i32) -> Option<(V3, bool)> {
        let l = ((dx * dx + dz * dz) as f32).sqrt();
        let (ux, uz) = (dx as f32 / l, dz as f32 / l);
        let ahead = |k: f32| V3::new(from.x + ux * STEP * k, from.y, from.z + uz * STEP * k);
        let q1 = ahead(1.0);
        self.probes += 1;
        if self
            .world
            .overlaps(&self.shape, V3::new(q1.x, q1.y + STEP_UP * 0.5, q1.z))
        {
            return None;
        }
        let drop = self.dims[1] + STEP_UP;
        // (first, cheaply: floor within a step of the body's height somewhere 2..LEAP_STEPS lattice steps on, on the
        // line or at the widest of the places beside it; most rims have none: a drop, a ledge over a lower floor)
        let mut floor = false;
        'far: for k in 2..=LEAP_STEPS {
            let q = ahead(k as f32);
            // (beside the line at every other step only)
            let offs: &[f32] = if k % 2 == 1 {
                &[0.0, 24.0, -24.0]
            } else {
                &[0.0]
            };
            for &off in offs {
                let a = V3::new(q.x - uz * off, q.y + STEP_UP, q.z + ux * off);
                self.probes += 1;
                if self
                    .world
                    .ray(a, V3::new(a.x, from.y - drop, a.z))
                    .is_some_and(|h| h.t < 0.999)
                {
                    floor = true;
                    break 'far;
                }
            }
        }
        if !floor {
            return None;
        }
        // the landing on the line, else beside it (a gap crossed at a slant: a post on one rim)
        'off: for off in LEAP_ASIDE {
            let mut gap = false;
            for k in 1..=LEAP_STEPS {
                // a gap on the way there: a place every third of a step with no floor a step under the body
                let mut fell = false;
                for j in 0..3 {
                    let t = (k - 1) as f32 + (j + 1) as f32 / 3.0;
                    let a = ahead(t);
                    let a = V3::new(
                        a.x - uz * off * t / k as f32,
                        a.y,
                        a.z + ux * off * t / k as f32,
                    );
                    self.probes += 1;
                    let open = self
                        .world
                        .ray(a, V3::new(a.x, a.y - drop, a.z))
                        .is_none_or(|h| h.t >= 0.999);
                    // a jump that falls short must leave the body alive: no gap over a kill volume, the void or
                    // a fall of more than ESCAPE_DROP (Two Towers' water: a bot died there short of a jump); tried
                    // at the first open place of each step
                    if open && !fell {
                        fell = true;
                        if !self.survives_fall(a) {
                            continue 'off;
                        }
                    }
                    gap |= open;
                }
                if !gap {
                    continue;
                }
                let q = ahead(k as f32);
                let Some(at) = self.stand(V3::new(q.x - uz * off, q.y, q.z + ux * off)) else {
                    continue;
                };
                // (the nearest far rim only: a farther one is a longer flight from the same run)
                if at.y - from.y <= STEP_UP && self.has_room(at) {
                    if self.leap_run(from, at, LEAP_PENALTY) {
                        return Some((at, false));
                    }
                    // BOT-278: else with the knife in hand
                    if self.leap_run(from, at, KNIFE_LEAP_PENALTY) {
                        return Some((at, true));
                    }
                }
                break;
            }
        }
        None
    }

    /// BOT-273: whether the body falling from `a` (its standing height) lands alive: on a floor at most
    /// [`ESCAPE_DROP`] lower, out of the kill volumes.
    fn survives_fall(&mut self, a: V3) -> bool {
        let low = V3::new(a.x, a.y - ESCAPE_DROP, a.z);
        self.probes += 1;
        let Some(h) = self.world.sweep(&self.shape, a, low) else {
            return false;
        };
        if h.t >= 0.999 {
            return false;
        }
        let at = a + (low - a) * h.t;
        !self
            .kill
            .iter()
            .any(|v| v.touches(&self.shape, at) || v.touches(&self.shape, a + (at - a) * 0.5))
    }

    /// BOT-273: whether the body (the movement code at 60 steps a second, run speed less [`LEAP_PENALTY`]) running
    /// from rest at the standing place `from` toward `to`, jumping at each of [`LEAP_TAKEOFFS`] (the floor's end ahead of
    /// its centre, lands within half a lattice step of `to`'s line short of it or beyond it, at most a step from
    /// `to`'s height, without falling more than a step below the lower of the two on the way.
    /// BOT-278: `penalty` the held weapon's ([`LEAP_PENALTY`] the rifle's, [`KNIFE_LEAP_PENALTY`] the knife's).
    fn leap_run(&mut self, from: V3, to: V3, penalty: f32) -> bool {
        let d = flat(from, to).max(1.0);
        let (nx, nz) = (-(to.z - from.z) / d, (to.x - from.x) / d);
        LEAP_SIDES.iter().all(|side| {
            let b = V3::new(to.x + nx * side, to.y, to.z + nz * side);
            LEAP_TAKEOFFS
                .iter()
                .all(|e| self.leap_run_at(from, b, *e, penalty))
        })
    }

    /// BOT-273: [`Self::leap_run`] with the jump once the floor ends within `edge` ahead.
    fn leap_run_at(&mut self, from: V3, to: V3, edge: f32, penalty: f32) -> bool {
        let p = MovementParams::default();
        let d = flat(from, to).max(1.0);
        let (ux, uz) = ((to.x - from.x) / d, (to.z - from.z) / d);
        // the run-up: from rest [`LEAP_RUNUP`] behind the take-off, where the body stands level with it and walks to it
        // (a take-off with no level run-up is none: the top of a ramp, where a follower that turned for the jump early
        // walked off the ramp's side on Two Towers)
        let back = V3::new(from.x - ux * LEAP_RUNUP, from.y, from.z - uz * LEAP_RUNUP);
        let Some(start) = self.stand(back).filter(|b| {
            (b.y - from.y).abs() <= LEVEL && self.supported(*b, from) && self.walkable(*b, from)
        }) else {
            return false;
        };
        let mut s =
            dc_sim::PlayerState::new(start, V3::new(self.dims[0], self.dims[1], self.dims[2]), &p);
        let input = |jump: bool, yaw: f32| dc_sim::TickInput {
            commands: dc_sim::Commands {
                forward: true,
                run: true,
                jump,
                ..dc_sim::Commands::default()
            },
            yaw,
            ctrl_state: 1,
            mods: dc_sim::SpeedMods {
                penalty,
                ..dc_sim::SpeedMods::default()
            },
            ..dc_sim::TickInput::default()
        };
        let (mut jumped, mut flying, mut landed) = (false, false, false);
        let low = from.y.min(to.y) - STEP_UP;
        for _ in 0..(LEAP_SECS * 60.0) as u32 {
            self.probes += 1;
            let edge = !jumped && s.on_ground && {
                let a = V3::new(s.pos.x + ux * edge, s.pos.y, s.pos.z + uz * edge);
                let b = V3::new(a.x, a.y - self.dims[1] - STEP_UP, a.z);
                self.world.ray(a, b).is_none_or(|h| h.t >= 0.999)
            };
            // (once down on the far side the body walks on to the landing node)
            let yaw = if landed {
                (to.x - s.pos.x).atan2(to.z - s.pos.z)
            } else {
                ux.atan2(uz)
            };
            s.step(&p, &*self.world, &input(edge, yaw), 1.0 / 60.0);
            jumped |= edge;
            flying |= jumped && !s.on_ground;
            if s.pos.y < low || self.kill.iter().any(|v| v.touches(&self.kill_shape, s.pos)) {
                return false;
            }
            if flying && s.on_ground && !landed {
                // down on the far side: past the gap, at the landing's height
                let along = (s.pos.x - from.x) * ux + (s.pos.z - from.z) * uz;
                if along < d - STEP || (s.pos.y - to.y).abs() > STEP_UP {
                    return false;
                }
                landed = true;
            }
            if landed && flat(s.pos, to) <= LEAP_REACHED && (s.pos.y - to.y).abs() <= STEP_UP {
                return true;
            }
        }
        false
    }

    /// BOT-273: whether the leg from the body at `pos` to the way's point `to` is a gap jump: a gap jump link of the
    /// grid leads onto `to`'s node from a node the body is on the way from (within half a lattice step of the line
    /// between the two, from a lattice step before the take-off node on; up to [`LEAP_LOW`] below its height and
    /// [`LEAP_RISE`] above it). A walk onto
    /// a node some other gap jump lands on is no jump.
    pub fn leap_leg(&self, pos: [f32; 3], to: [f32; 3]) -> bool {
        self.leap_leg_link(pos, to).is_some()
    }

    /// BOT-278: whether that leg is a gap jump made only with the knife in hand.
    pub fn knife_leap_leg(&self, pos: [f32; 3], to: [f32; 3]) -> bool {
        self.leap_leg_link(pos, to)
            .is_some_and(|l| self.knife_leaps.contains(&l))
    }

    /// BOT-278: whether the way's leg from the point `a` to the next point `b` is a knife gap jump of the grid.
    pub fn knife_link(&self, a: [f32; 3], b: [f32; 3]) -> bool {
        let k = |p: [f32; 3]| key_of(V3::new(p[0], p[1], p[2]));
        self.knife_leaps.contains(&(k(a), k(b)))
    }

    /// BOT-278: whether the ways may take the knife gap jumps (a body that can draw a knife: not an infected with
    /// claws, not one without a melee weapon); returns whether that changed.
    pub fn set_knife(&mut self, on: bool) -> bool {
        let changed = self.knife != on;
        self.knife = on;
        changed
    }

    /// BOT-278: whether the grid has a knife gap jump.
    pub fn has_knife_leaps(&self) -> bool {
        !self.knife_leaps.is_empty()
    }

    fn leap_leg_link(&self, pos: [f32; 3], to: [f32; 3]) -> Option<(Key, Key)> {
        let t = V3::new(to[0], to[1], to[2]);
        let (p, k) = (V3::new(pos[0], pos[1], pos[2]), key_of(t));
        self.leaps.iter().copied().find(|(a, b)| {
            *b == k
                && self.nodes.get(a).is_some_and(|n| {
                    let d = flat(n.pos, t).max(1.0);
                    let (ux, uz) = ((t.x - n.pos.x) / d, (t.z - n.pos.z) / d);
                    let (rx, rz) = (p.x - n.pos.x, p.z - n.pos.z);
                    let along = rx * ux + rz * uz;
                    let aside = (rx * uz - rz * ux).abs();
                    (-STEP..=d).contains(&along)
                        && aside <= STEP * 0.5
                        && (-LEAP_LOW..=LEAP_RISE).contains(&(p.y - n.pos.y))
                })
        })
    }

    /// BOT-273: whether the floor ends within `ahead` of the body at `pos` toward `to` (the rim of a gap).
    pub fn at_rim(&self, pos: [f32; 3], to: [f32; 3], ahead: f32) -> bool {
        let (p, t) = (
            V3::new(pos[0], pos[1], pos[2]),
            V3::new(to[0], to[1], to[2]),
        );
        let d = flat(p, t);
        if d < 1.0 {
            return false;
        }
        let a = V3::new(
            p.x + (t.x - p.x) / d * ahead,
            p.y,
            p.z + (t.z - p.z) / d * ahead,
        );
        let b = V3::new(a.x, a.y - self.dims[1] - STEP_UP, a.z);
        self.world.ray(a, b).is_none_or(|h| h.t >= 0.999)
    }

    /// BOT-118: whether the body walks from the standing place `a` to the known node at `b`: a flat step or a drop
    /// (a step up of at most [`STEP_UP`]) over floor, or a stairway that ends at `b`.
    // DC-DEFAULT: BOT-118 (proposed)
    fn reaches(&mut self, a: V3, b: V3) -> bool {
        if b.y - a.y <= STEP_UP + 1.0
            && self.walkable(a, b)
            && self.supported(a, b)
            && self.room_up(a, b)
        {
            return true;
        }
        if self
            .climb(a, b)
            .is_some_and(|c| flat(c, b) < 1.0 && (c.y - b.y).abs() <= 2.0)
        {
            return true;
        }
        // BOT-119: or a walk off an edge that lands on it
        if a.y - b.y > STEP_UP
            && self
                .walk_off(a, b)
                .is_some_and(|c| flat(c, b) < 1.0 && (c.y - b.y).abs() <= 2.0)
        {
            return true;
        }
        // BOT-132: or a jump up onto it
        let jump = b.y - a.y > STEP_UP
            && self
                .jump_up(a, b)
                .is_some_and(|c| flat(c, b) < 1.0 && (c.y - b.y).abs() <= 2.0);
        self.last_jump |= jump;
        jump
    }

    /// BOT-131: whether the body halfway between the standing places `a` and `b` has floor under it: the body
    /// dropped from the higher of the two (half a step raised) meets something no lower than [`STEP_DOWN`] below the
    /// lower one. A crack or a gap over water between two floors wider than the body is no step (the sweep between
    /// the two raised ends passes over it); a gap narrower than the body carries it on its edges, as the mover does.
    // DC-DEFAULT: BOT-131 (proposed)
    fn floor_between(&mut self, a: V3, b: V3) -> bool {
        let m = (a + b) * 0.5;
        let top = V3::new(m.x, a.y.max(b.y) + STEP_UP * 0.5, m.z);
        let low = V3::new(m.x, a.y.min(b.y) - STEP_DOWN, m.z);
        self.probes += 1;
        // BOT-139: and that floor is standable (a steep facet halfway slides the body off: Two Towers' rocks by the
        // water)
        self.world
            .sweep(&self.shape, top, low)
            .is_some_and(|h| h.face_normal.y >= self.standable)
    }

    /// Whether the body finds a floor all along the straight line from `a` to `b` (both standing positions): a
    /// standing place at every half step, none in a kill volume. String pulling takes a shortcut only over floor, so
    /// a straight leg never crosses water or a drop that the grid went around. BOT-112: and no standing place on the
    /// way lies more than [`STEP_UP`] above the one before it (a shortcut up an edge the body cannot step).
    // DC-DEFAULT: BOT-111 (proposed), BOT-112 (proposed)
    fn supported(&mut self, a: V3, b: V3) -> bool {
        let n = (flat(a, b) / (STEP * 0.5)).ceil() as u32;
        let mut last = a.y;
        for k in 1..n {
            let t = k as f32 / n as f32;
            match self.stand(a + (b - a) * t) {
                Some(s) if s.y - last <= STEP_UP => last = s.y,
                _ => return false,
            }
        }
        b.y - last <= STEP_UP
    }

    /// Adds the place the bot stands at (a spawn, or wherever it is) as a node when it is not known yet.
    pub fn seed(&mut self, pos: [f32; 3]) -> bool {
        self.seed_key(pos).is_some()
    }

    /// [`Self::seed`]: the key of the node added. BOT-131: where the body does not fit at its own place (it stands
    /// flush with a wall or a ledge's side, which the overlap test counts as inside), the places [`SEED_NUDGE`] units
    /// to each side are tried, so a bot pushed against a wall still joins the grid.
    // DC-DEFAULT: BOT-131 (proposed)
    fn seed_key(&mut self, pos: [f32; 3]) -> Option<Key> {
        let p = V3::new(pos[0], pos[1], pos[2]);
        if self.nodes.contains_key(&key_of(p)) {
            return None;
        }
        let at = self.stand(p).or_else(|| {
            SEED_NUDGE.iter().find_map(|r| {
                DIRS.iter().find_map(|(dx, dz)| {
                    let l = ((dx * dx + dz * dz) as f32).sqrt();
                    let q = V3::new(p.x + *dx as f32 / l * r, p.y, p.z + *dz as f32 / l * r);
                    self.stand(q)
                })
            })
        })?;
        let k = key_of(at);
        if self.nodes.contains_key(&k) {
            return None;
        }
        self.nodes.insert(
            k,
            Node {
                pos: at,
                links: Vec::new(),
                expanded: false,
            },
        );
        self.frontier.push_back(k);
        self.home.get_or_insert(k);
        self.changes += 1;
        Some(k)
    }

    /// Grows the grid by up to `budget` probes from its frontier; returns the nodes added. With a `focus` the
    /// frontier place nearest to it is looked at first (the grid grows toward where the bot wants to go), else
    /// the oldest.
    pub fn expand(&mut self, budget: usize, focus: Option<[f32; 3]>) -> usize {
        match focus {
            Some(f) => {
                let fp = V3::new(f[0], f[1], f[2]);
                self.expand_by(budget, Some(&|p: V3| dist(p, fp)))
            }
            None => self.expand_by(budget, None),
        }
    }

    /// Grows the grid by up to `budget` probes from the frontier places with the least way from `a` to `b` through
    /// them (the sum of the two distances): the places along the line between the two are looked at first, from both
    /// ends, and the band widens where the line is blocked. Returns the nodes added.
    // DC-DEFAULT: FT-S11 (proposed) growth between an AI and its target
    pub fn expand_between(&mut self, budget: usize, a: [f32; 3], b: [f32; 3]) -> usize {
        let (pa, pb) = (V3::new(a[0], a[1], a[2]), V3::new(b[0], b[1], b[2]));
        let start = self.probes;
        let mut added = self.expand_reached(budget, pb);
        let left = budget.saturating_sub((self.probes - start) as usize);
        if left > 0 {
            added += self.expand_by(left, Some(&|p: V3| dist(p, pa) + dist(p, pb)));
        }
        added
    }

    /// BOT-139: grows, by up to `budget` probes, the frontier places the last partial search toward (near) `to` reached
    /// from its start, the one with the least way to it plus straight distance to `to` first: an A* over the places
    /// not grown yet. Growth by the band between the follower and its goal alone never grew a way that first leads
    /// away from the goal (Waverider: a deck whose way down starts 1000 units back; Two Towers: intel cases reached
    /// only by drops from an upper walk), so the follower stood at the end of its partial way while the grid grew
    /// elsewhere. Returns the nodes added.
    // DC-DEFAULT: BOT-139 (proposed)
    fn expand_reached(&mut self, budget: usize, to: V3) -> usize {
        if self.reach_to.is_none_or(|r| dist(r, to) > STEP * 3.0) {
            return 0;
        }
        let mut added = 0;
        let start = self.probes;
        while self.probes - start < budget as u64 {
            let Some(Open { key: k, .. }) = self.reach_heap.pop() else {
                break;
            };
            // (a place grown meanwhile, or no longer reached, is skipped; it stays on the frontier, where growing it
            // again costs nothing)
            if !self.reach.contains_key(&k) {
                continue;
            }
            added += self.grow_node(k);
            self.reach.remove(&k);
        }
        added
    }

    /// BOT-139: a frontier place reached at way cost `c` joins the reached places (and their heap).
    fn reach_add(&mut self, k: Key, c: f32) {
        let Some(to) = self.reach_to else {
            return;
        };
        let Some(pos) = self.nodes.get(&k).filter(|n| !n.expanded).map(|n| n.pos) else {
            return;
        };
        if self.reach.get(&k).is_some_and(|old| *old <= c) {
            return;
        }
        self.reach.insert(k, c);
        self.reach_heap.push(Open {
            f: c + dist(pos, to),
            key: k,
        });
    }

    /// [`Self::expand`] with the frontier place of the least `score` looked at first (`None`: the oldest).
    fn expand_by(&mut self, budget: usize, score: Option<&dyn Fn(V3) -> f32>) -> usize {
        let mut added = 0;
        let start = self.probes;
        while self.probes - start < budget as u64 {
            let k = match score {
                Some(score) => {
                    let best = self
                        .frontier
                        .iter()
                        .enumerate()
                        .filter_map(|(i, k)| self.nodes.get(k).map(|n| (i, score(n.pos))))
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                        .map(|x| x.0);
                    match best {
                        Some(i) => self.frontier.remove(i).unwrap(),
                        None => match self.leap_queue.pop_front() {
                            Some((k, dx, dz)) => {
                                added += self.grow_leap(k, dx, dz);
                                continue;
                            }
                            None => break,
                        },
                    }
                }
                None => match self.frontier.pop_front() {
                    Some(k) => k,
                    None => match self.leap_queue.pop_front() {
                        Some((k, dx, dz)) => {
                            added += self.grow_leap(k, dx, dz);
                            continue;
                        }
                        None => break,
                    },
                },
            };
            added += self.grow_node(k);
        }
        added
    }

    /// Adds the place `pos` as a node (as [`Self::seed`]) and grows it at once (its links to the lattice places
    /// around it); `true` when the node is new. A mover that seeds where it walks has its own place linked before it
    /// plans from there.
    // DC-DEFAULT: FT-S11 (proposed)
    pub fn seed_grown(&mut self, pos: [f32; 3]) -> bool {
        let Some(k) = self.seed_key(pos) else {
            return false;
        };
        if let Some(i) = self.frontier.iter().position(|f| *f == k) {
            self.frontier.remove(i);
        }
        self.grow_node(k);
        true
    }

    /// BOT-282: the queued gap jumps (BOT-273) from the nodes within [`LEAP_NEAR`] (flat, and [`LEAP_NEAR_RISE`] in
    /// height) of any of `places`, tried now rather than once every walk is grown: a grid grown a step at a time (a
    /// bot's, rebuilt each round, its frontier never empty on a large world) never got to them, and a partial way that
    /// ended at a gap's rim or near its goal stayed short. Returns the nodes added (none on a grid without gap jumps:
    /// its queue is empty).
    // DC-DEFAULT: BOT-282 (proposed)
    pub fn leap_near(&mut self, places: &[[f32; 3]]) -> usize {
        if self.leap_queue.is_empty() {
            return 0;
        }
        let near = |p: V3| {
            places.iter().any(|q| {
                flat(p, V3::new(q[0], q[1], q[2])) <= LEAP_NEAR
                    && (p.y - q[1]).abs() <= LEAP_NEAR_RISE
            })
        };
        let queue = std::mem::take(&mut self.leap_queue);
        let (mine, rest): (Vec<_>, Vec<_>) = queue
            .into_iter()
            .partition(|(k, _, _)| self.nodes.get(k).is_some_and(|n| near(n.pos)));
        self.leap_queue = rest.into();
        mine.into_iter()
            .map(|(k, dx, dz)| self.grow_leap(k, dx, dz))
            .sum()
    }

    /// BOT-273: the gap jump from the node at `k` toward the lattice direction (`dx`, `dz`), where no walk leads that
    /// way: a link to its landing (a new node on the frontier, or the node known there when the body's run lands on
    /// it). The grid tries these only once every walk is grown: tried as the nodes grew, their probes slowed the
    /// growth of the walks, and on Two Towers a bot's partial way changed and it slid off a ramp's side into the water.
    /// Returns the nodes added.
    fn grow_leap(&mut self, k: Key, dx: i32, dz: i32) -> usize {
        let Some(pos) = self.nodes.get(&k).map(|n| n.pos) else {
            return 0;
        };
        let Some((at, knife)) = self.leap(pos, dx, dz) else {
            return 0;
        };
        let penalty = if knife {
            KNIFE_LEAP_PENALTY
        } else {
            LEAP_PENALTY
        };
        let qk = key_of(at);
        if qk == k {
            return 0;
        }
        let mut added = 0;
        match self.nodes.get(&qk).map(|n| n.pos) {
            Some(np) => {
                if dist(np, at) > 1.0
                    && ((np.y - pos.y).abs() > STEP_UP || !self.leap_run(pos, np, penalty))
                {
                    return 0;
                }
            }
            None => {
                self.nodes.insert(
                    qk,
                    Node {
                        pos: at,
                        links: Vec::new(),
                        expanded: false,
                    },
                );
                self.frontier.push_back(qk);
                added += 1;
            }
        }
        if let Some(n) = self.nodes.get_mut(&k) {
            if !n.links.contains(&qk) {
                n.links.push(qk);
            }
        }
        self.leaps.insert((k, qk));
        if knife {
            self.knife_leaps.insert((k, qk));
        }
        self.changes += 1;
        added
    }

    /// Grows the node at `k` once: a link to each lattice place around it the body walks to (new places become
    /// nodes on the frontier). Returns the nodes added.
    fn grow_node(&mut self, k: Key) -> usize {
        let mut added = 0;
        let Some(node) = self.nodes.get(&k).cloned() else {
            return 0;
        };
        if node.expanded {
            return 0;
        }
        let mut links = node.links.clone();
        // BOT-139: the cost of the way to this node from the last partial search's start, when it reached it
        let reached = self.reach.remove(&k);
        for (dx, dz) in DIRS {
            let q = V3::new(
                node.pos.x + dx as f32 * STEP,
                node.pos.y,
                node.pos.z + dz as f32 * STEP,
            );
            // BOT-112: where the lattice place is no way, the places half a step to either side of it (a door
            // or a gap narrower than the lattice that its columns miss)
            let (sx, sz) = {
                let l = ((dx * dx + dz * dz) as f32).sqrt();
                (-dz as f32 / l * STEP * 0.5, dx as f32 / l * STEP * 0.5)
            };
            self.last_jump = false;
            let mut found = self.step_to(node.pos, k, q);
            for side in [1.0f32, -1.0] {
                if found.is_none() {
                    found =
                        self.step_to(node.pos, k, V3::new(q.x + side * sx, q.y, q.z + side * sz));
                }
            }
            // BOT-139: else the place half a step ahead, where the body stands there (a corridor whose lattice
            // place falls on a post or the edge of a kill volume: Overdose's way out of the spawn hall)
            if found.is_none() {
                let h = V3::new(
                    node.pos.x + dx as f32 * STEP * 0.5,
                    node.pos.y,
                    node.pos.z + dz as f32 * STEP * 0.5,
                );
                if self.stand(h).is_some_and(|at| key_of(at) != k) {
                    found = self.step_to(node.pos, k, h);
                }
            }
            // BOT-118: the link leads to the node already known at that key, which may stand up to a lattice
            // step away from the place just probed (a half-step side probe, a stairway end): the body must reach
            // that node itself, or the link is not made (a link checked only to the probed place led bots into
            // railings and stair sides on Gray Hammer and kept them pushing there)
            let walked = match found {
                None => None,
                Some(at) if key_of(at) == k => continue,
                Some(at) => match self.nodes.get(&key_of(at)).map(|n| n.pos) {
                    Some(np) if dist(np, at) > 1.0 => match self.reaches(node.pos, np) {
                        true => Some(np),
                        false => continue,
                    },
                    _ => Some(at),
                },
            };
            // BOT-273: else (no floor that way at all) a gap jump that way, tried once the grid's walks are all grown
            // (see `grow_leap`)
            let Some(at) = walked else {
                if self.leaping && self.gap_jumps {
                    self.leap_queue.push_back((k, dx, dz));
                }
                continue;
            };
            let qk = key_of(at);
            if !links.contains(&qk) {
                links.push(qk);
            }
            // BOT-132: a link up that takes a jump costs more on a plan
            if self.last_jump {
                self.jumps.insert((k, qk));
            }
            // BOT-139: a place this one leads to joins the reached frontier (as the search would cost it)
            let reach_cost = reached.map(|gk| {
                let extra = if self.last_jump {
                    JUMP_COST
                } else if node.pos.y - at.y > STEP_DOWN {
                    FALL_COST
                } else {
                    0.0
                };
                gk + dist(node.pos, at) + extra
            });
            // BOT-112: a link is walked both ways only when the way back climbs at most STEP_UP or is a stairway;
            // a ledge the bot drops from is not a way up
            // BOT-141: a stairway back that ends at this node (before: any stairway toward its flat place, so a drop
            // of 153 under Waverider's deck was linked back up and the bots stood under the deck trying it)
            // BOT-185: a step up back onto a crate's corner is no way (see `room_up`)
            let back = (node.pos.y - at.y <= STEP_UP && self.room_up(at, node.pos))
                || self
                    .climb(at, node.pos)
                    .is_some_and(|c| (c.y - node.pos.y).abs() <= STEP_UP);
            match self.nodes.get_mut(&qk) {
                Some(n) => {
                    if back && !n.links.contains(&k) {
                        n.links.push(k);
                    }
                }
                None => {
                    self.nodes.insert(
                        qk,
                        Node {
                            pos: at,
                            links: if back { vec![k] } else { Vec::new() },
                            expanded: false,
                        },
                    );
                    self.frontier.push_back(qk);
                    added += 1;
                }
            }
            // BOT-139: a place this one leads to joins the reached frontier (as the search would cost it)
            if let Some(c) = reach_cost {
                self.reach_add(qk, c);
            }
        }
        if let Some(n) = self.nodes.get_mut(&k) {
            n.links = links;
            n.expanded = true;
        }
        added += self.attach_ladders(k);
        self.changes += 1;
        added
    }

    /// BOT-132: the ladder ways near the node at `k` join the grid: for each ladder whose foot or top place lies
    /// within a lattice step and a half of the node (and 40 units in height), the foot and the top become nodes,
    /// linked both ways (a climb), and the node is linked to the nearer of them where the body reaches it. Returns
    /// the nodes added.
    // DC-DEFAULT: BOT-132 (proposed)
    fn attach_ladders(&mut self, k: Key) -> usize {
        let Some(here) = self.nodes.get(&k).map(|n| n.pos) else {
            return 0;
        };
        let near = |p: V3| flat(p, here) <= STEP * 1.5 && (p.y - here.y).abs() <= 40.0;
        let mut added = 0;
        for i in 0..self.ladders.len() {
            let (foot, top, joined) = self.ladders[i];
            if !(near(foot) || near(top)) {
                continue;
            }
            let keys = match joined {
                Some(keys) => keys,
                None => {
                    let keys = [
                        self.ladder_end(i, 0, foot, &mut added),
                        self.ladder_end(i, 1, top, &mut added),
                    ];
                    for (a, b) in [(keys[0], keys[1]), (keys[1], keys[0])] {
                        if let Some(n) = self.nodes.get_mut(&a) {
                            if !n.links.contains(&b) {
                                n.links.push(b);
                            }
                        }
                        self.climbs.insert((a, b));
                    }
                    self.ladders[i].2 = Some(keys);
                    keys
                }
            };
            // the node and the ladder end next to it
            for e in keys {
                let Some(ep) = self.nodes.get(&e).map(|n| n.pos) else {
                    continue;
                };
                if e == k || !near(ep) {
                    continue;
                }
                if self.reaches(here, ep) {
                    if let Some(n) = self.nodes.get_mut(&k) {
                        if !n.links.contains(&e) {
                            n.links.push(e);
                        }
                    }
                }
                if self.reaches(ep, here) {
                    if let Some(n) = self.nodes.get_mut(&e) {
                        if !n.links.contains(&k) {
                            n.links.push(k);
                        }
                    }
                }
            }
        }
        added
    }

    /// BOT-197: the key of the node that stands for end `j` (0 the foot, 1 the top) of ladder `i` at `p`: the node at
    /// the end's lattice key when it stands within a step of `p`, else a new node at `p` under that key when no node
    /// holds it, else (the key is held by a place more than a step off) [`Self::end_stand_in`], else a new node at `p`
    /// under a key of the ladder end's own, outside the lattice ([`ladder_key`]). Before, an end with neither was not
    /// used and the ladder, marked joined at the first node grown near it, never joined the grid (a stand-in exists
    /// only once the lattice places beside the end are grown, which growth toward a goal may not have done yet).
    fn ladder_end(&mut self, i: usize, j: usize, p: V3, added: &mut usize) -> Key {
        let k = key_of(p);
        let k = match self.nodes.get(&k) {
            Some(n) if dist(n.pos, p) > STEP => match self.end_stand_in(k, p) {
                Some(s) => return s,
                None => ladder_key(i, j),
            },
            Some(_) => return k,
            None => k,
        };
        if let std::collections::hash_map::Entry::Vacant(e) = self.nodes.entry(k) {
            e.insert(Node {
                pos: p,
                links: Vec::new(),
                expanded: false,
            });
            self.frontier.push_back(k);
            *added += 1;
        }
        k
    }

    /// BOT-197: the key of the node nearest a ladder's end `p` among the keys beside `k` (the end's own key, which a
    /// lattice place more than a step off holds), at most a lattice step from `p` and a step in height. Before, such an
    /// end was not used and the ladder joined no way: grown from Waverider's lower deck, the grid's lattice place 55
    /// units off the spawn ladder's foot held the foot's key, the top still joined the grid (it grew the spawn platform
    /// as an island with no way off) and a bot that spawned there paced the platform's far end for a minute.
    // DC-DEFAULT: BOT-197 (proposed)
    fn end_stand_in(&self, k: Key, p: V3) -> Option<Key> {
        let mut best: Option<(f32, Key)> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let c = (k.0 + dx, k.1 + dy, k.2 + dz);
                    let Some(n) = self.nodes.get(&c) else {
                        continue;
                    };
                    let d = dist(n.pos, p);
                    if d <= STEP && (n.pos.y - p.y).abs() <= STEP_UP && best.is_none_or(|b| d < b.0)
                    {
                        best = Some((d, c));
                    }
                }
            }
        }
        best.map(|b| b.1)
    }

    /// BOT-132: the grid with the world's ladders (their volumes): each one's foot (a standing place beside it at
    /// most [`LADDER_END`] above its bottom, on one side of its face) and top (a standing place at most
    /// [`LADDER_END`] below and [`STEP_UP`] above its top, beyond the wall on the other side, else on the same side), a body's width beyond
    /// the ladder. A ladder with both becomes
    /// a two-way link of the grid once the grid grows near either end (the body climbs a ladder it walks into
    /// toward its goal's height, BOT-61). Before, the grid had no ladder links: Two Towers' lower floor by the water
    /// (an intel case at y -967) was reached only by a fall and left by no way.
    // DC-DEFAULT: BOT-132 (proposed)
    pub fn with_ladders(mut self, ladders: &[ConvexVolume]) -> Self {
        let r = self.dims[0].max(self.dims[2]);
        let hh = self.dims[1];
        for v in ladders {
            let c = V3::new((v.lo.x + v.hi.x) * 0.5, 0.0, (v.lo.z + v.hi.z) * 0.5);
            let (ex, ez) = ((v.hi.x - v.lo.x) * 0.5, (v.hi.z - v.lo.z) * 0.5);
            // the two sides of the ladder's face (its thin axis): the foot on one, the top beyond the wall it stands
            // against on the other (else on the same side: a ladder up a free-standing post); BOT-154: else beside
            // its ends (`side(2.0)`, `side(-2.0)`: a ladder in a shaft whose hatch opens beside it)
            let side = |sg: f32, out: f32| {
                let (s, wide) = (sg.signum(), sg.abs() > 1.5);
                if (ex <= ez) != wide {
                    V3::new(c.x + s * (ex + r + 8.0 + out), 0.0, c.z)
                } else {
                    V3::new(c.x, 0.0, c.z + s * (ez + r + 8.0 + out))
                }
            };
            // BOT-154: an end's floor may lie up to LADDER_END inside the ladder's span (a volume that reaches into
            // the floor slab under it, a top that ends above the floor it leads to), probed from up to two steps higher
            // at the foot and a step and a half lower at the top where the body does not stand from the end itself (a
            // low ceiling over a cellar's hatch)
            let foot_at = |nav: &mut Self, p: V3| {
                [0.0, STEP_UP, STEP_UP * 2.0]
                    .into_iter()
                    .find_map(|up| nav.stand(V3::new(p.x, v.lo.y + hh + up, p.z)))
                    .filter(|s| s.y - hh <= v.lo.y + LADDER_END && s.y - hh >= v.lo.y - STEP_DOWN)
            };
            let top_at = |nav: &mut Self, p: V3| {
                [0.0, STEP_UP * 0.5, STEP_UP, STEP_UP * 1.5]
                    .into_iter()
                    .find_map(|down| nav.stand(V3::new(p.x, v.hi.y + hh - down, p.z)))
                    .filter(|s| s.y - hh >= v.hi.y - LADDER_END)
            };
            let mut ends = None;
            'foot: for sg in [1.0f32, -1.0, 2.0, -2.0] {
                let Some(f) = foot_at(&mut self, side(sg, 0.0)) else {
                    continue;
                };
                for tg in [-sg, sg, 2.0 * sg.abs().min(1.0), -2.0 * sg.abs().min(1.0)] {
                    // BOT-176: else half a step farther out (a hatch that opens wider than the ladder: the body's
                    // centre a body's width beyond the ladder still hangs over the shaft)
                    for out in [0.0, LADDER_OUT] {
                        if let Some(t) = top_at(&mut self, side(tg, out)) {
                            ends = Some((f, t));
                            break 'foot;
                        }
                    }
                }
            }
            let (foot, top) = (ends.map(|e| e.0), ends.map(|e| e.1));
            if let (Some(f), Some(t)) = (foot, top) {
                if t.y - f.y > CLIMB_MAX {
                    self.ladders.push((f, t, None));
                }
            }
        }
        self
    }

    /// BOT-119: brings the set of nodes with a way back to the first seeded place up to date.
    fn refresh_escape(&mut self) {
        if !self.pits {
            return;
        }
        let Some(home) = self.home else {
            return;
        };
        if self.escape.as_ref().is_some_and(|e| e.0 == self.changes) {
            return;
        }
        let mut rev: HashMap<Key, Vec<Key>> = HashMap::new();
        for (k, n) in &self.nodes {
            for l in &n.links {
                rev.entry(*l).or_default().push(*k);
            }
        }
        // BOT-139: a node from which a way leads to a place not grown yet is no pit either (a way back may still be
        // found there): only a part of the grid that is all grown and has no way back is one. Before, every floor
        // below a drop counted as a pit until the grid had found the way back up from it, so no plan took a drop down
        // to a goal below (Two Towers' intel cases under the upper walk, the floor by the water)
        let mut seen: HashSet<Key> = self
            .nodes
            .iter()
            .filter(|(_, n)| !n.expanded)
            .map(|(k, _)| *k)
            .collect();
        seen.insert(home);
        let mut q: VecDeque<Key> = seen.iter().copied().collect();
        while let Some(k) = q.pop_front() {
            for f in rev.get(&k).into_iter().flatten() {
                if seen.insert(*f) {
                    q.push_back(*f);
                }
            }
        }
        self.escape = Some((self.changes, seen));
    }

    /// BOT-141: whether a jump link of the grid leads onto the node at `p` (the top of a jump up).
    pub fn jumped_onto(&self, p: [f32; 3]) -> bool {
        let k = key_of(V3::new(p[0], p[1], p[2]));
        self.jumps.iter().any(|(_, b)| *b == k)
    }

    /// BOT-186: the take-off of a jump link of the grid onto the node at `top` (a node the link leaves from, at most a
    /// step above or below `near`, nearest to `near` flat): the grid's jump test raised the body there.
    pub fn jump_takeoff(&self, top: [f32; 3], near: [f32; 3]) -> Option<[f32; 3]> {
        let k = key_of(V3::new(top[0], top[1], top[2]));
        let q = V3::new(near[0], near[1], near[2]);
        self.jumps
            .iter()
            .filter(|(_, b)| *b == k)
            .filter_map(|(a, b)| self.nodes.get(a).filter(|n| n.links.contains(b)))
            .map(|n| n.pos)
            .filter(|p| (p.y - q.y).abs() <= STEP_UP)
            // (ties by place: the jump set's order is no order)
            .min_by(|a, b| {
                flat(*a, q)
                    .total_cmp(&flat(*b, q))
                    .then(a.x.total_cmp(&b.x))
                    .then(a.z.total_cmp(&b.z))
            })
            .map(|p| [p.x, p.y, p.z])
    }

    /// BOT-197: whether a take-off of a jump link onto the node at `top` stands more than `by` below `pos` (and at most
    /// a step), nearer (flat) to the top than `pos`: the ground slopes down to the ledge's foot.
    pub fn takeoff_below(&self, top: [f32; 3], pos: [f32; 3], by: f32) -> bool {
        let k = key_of(V3::new(top[0], top[1], top[2]));
        let (t, q) = (
            V3::new(top[0], top[1], top[2]),
            V3::new(pos[0], pos[1], pos[2]),
        );
        self.jumps
            .iter()
            .filter(|(_, b)| *b == k)
            .filter_map(|(a, b)| self.nodes.get(a).filter(|n| n.links.contains(b)))
            .any(|n| {
                let d = q.y - n.pos.y;
                d > by && d <= STEP_UP && flat(n.pos, t) < flat(q, t)
            })
    }

    /// BOT-162: whether the place `p` lies at a ladder's top: within two lattice steps (flat) and [`LADDER_END`] in
    /// height of a ladder's top end (the way's next point may be a node beside the end).
    pub fn laddered_onto(&self, p: [f32; 3]) -> bool {
        let q = V3::new(p[0], p[1], p[2]);
        self.ladders
            .iter()
            .any(|(_, t, _)| flat(*t, q) <= STEP * 2.0 && (t.y - q.y).abs() <= LADDER_END)
    }

    /// BOT-166: the foot and top of the ladder whose foot lies at `foot` and whose top lies at `top` (each within two
    /// lattice steps flat and [`LADDER_END`] in height of the ladder's end): `foot` -> `top` is a climb, no jump.
    pub fn ladder_ends(&self, foot: [f32; 3], top: [f32; 3]) -> Option<([f32; 3], [f32; 3])> {
        let a = V3::new(foot[0], foot[1], foot[2]);
        self.ladder_topped(top).filter(|(f, _)| {
            let f = V3::new(f[0], f[1], f[2]);
            flat(f, a) <= STEP * 2.0 && (f.y - a.y).abs() <= LADDER_END
        })
    }

    /// BOT-167: the ends (foot first) of the ladders not joined to the grid yet with an end within `r` (flat) of `p`.
    pub fn ladders_unjoined_near(&self, p: [f32; 3], r: f32) -> Vec<[f32; 3]> {
        let q = V3::new(p[0], p[1], p[2]);
        self.ladders
            .iter()
            .filter(|(f, t, ends)| ends.is_none() && (flat(*f, q) <= r || flat(*t, q) <= r))
            .flat_map(|(f, t, _)| [[f.x, f.y, f.z], [t.x, t.y, t.z]])
            .collect()
    }

    /// BOT-166: the foot and top of the ladder whose top lies at `top` (within two lattice steps flat and
    /// [`LADDER_END`] in height of the ladder's top end).
    pub fn ladder_topped(&self, top: [f32; 3]) -> Option<([f32; 3], [f32; 3])> {
        let b = V3::new(top[0], top[1], top[2]);
        self.ladders
            .iter()
            .find(|(_, t, _)| flat(*t, b) <= STEP * 2.0 && (t.y - b.y).abs() <= LADDER_END)
            .map(|(f, t, _)| ([f.x, f.y, f.z], [t.x, t.y, t.z]))
    }

    /// BOT-145: takes out every link that leads up onto the node at `top`, or onto a node beside it at its height
    /// (within [`REFUSE_NEAR`]), from a node more than a step below (a jump, a ladder or a stairway up: the body did not
    /// get up there, or its jump test refused the flight; the parallel links along the same ledge lead to the same
    /// face); returns the links taken out (from, to), for [`Self::relink`].
    // DC-DEFAULT: BOT-145 (proposed)
    pub(crate) fn unlink_ups_onto(&mut self, top: [f32; 3]) -> Vec<(Key, Key)> {
        let k = key_of(V3::new(top[0], top[1], top[2]));
        let Some(t) = self.nodes.get(&k).map(|n| n.pos) else {
            return Vec::new();
        };
        let tops: HashMap<Key, V3> = self
            .nodes
            .iter()
            .filter(|(_, n)| flat(n.pos, t) <= REFUSE_NEAR && (n.pos.y - t.y).abs() <= STEP_UP)
            .map(|(k, n)| (*k, n.pos))
            .collect();
        let mut out = Vec::new();
        for (a, n) in self.nodes.iter_mut() {
            let p = n.pos;
            n.links.retain(|l| {
                let up = tops
                    .get(l)
                    .is_some_and(|q| q.y - p.y > STEP_UP + 1.0 && flat(*q, p) <= STEP * 3.0);
                if up {
                    out.push((*a, *l));
                }
                !up
            });
        }
        if !out.is_empty() {
            self.changes += 1;
        }
        out
    }

    /// BOT-145: puts a link taken out by [`Self::unlink_jumps_onto`] back.
    pub(crate) fn relink(&mut self, (a, b): (Key, Key)) {
        if !self.nodes.contains_key(&b) {
            return;
        }
        if let Some(n) = self.nodes.get_mut(&a) {
            if !n.links.contains(&b) {
                n.links.push(b);
                self.changes += 1;
            }
        }
    }

    /// BOT-119: whether the node at `k` lies in a pit (no way back to the first seeded place, as last computed).
    fn in_pit(&self, k: &Key) -> bool {
        self.escape.as_ref().is_some_and(|e| !e.1.contains(k))
    }

    /// The nodes within `r` units (flat) of `p` and the places their links lead to (diagnostics and tests).
    pub fn links_near(&self, p: [f32; 3], r: f32) -> Vec<([f32; 3], Vec<[f32; 3]>)> {
        let c = V3::new(p[0], p[1], p[2]);
        let mut out: Vec<([f32; 3], Vec<[f32; 3]>)> = self
            .nodes
            .values()
            .filter(|n| flat(n.pos, c) <= r)
            .map(|n| {
                let to = n
                    .links
                    .iter()
                    .filter_map(|l| self.nodes.get(l))
                    .map(|m| [m.pos.x, m.pos.y, m.pos.z])
                    .collect();
                ([n.pos.x, n.pos.y, n.pos.z], to)
            })
            .collect();
        out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
        out
    }

    /// BOT-184: links deep walks off an edge toward `goal`, a place no node stands near (a Spy Hunt case the grid
    /// grown in full does not reach): from every node within [`REACH_DOWN_NEAR`] (flat) of it that stands more than
    /// [`FALL_DROP`] and at most [`DEEP_DROP`] (and a step) above it, toward each lattice place round the node, the
    /// places beside it and the place half a step ahead, a walk off the edge that falls more than [`FALL_DROP`] and at
    /// most [`DEEP_DROP`] onto standable floor with no danger a lattice step round the landing and no node yet. Each
    /// landing becomes a node the grid grows from (the link is one way). Returns the links made.
    // DC-DEFAULT: BOT-184 (proposed)
    pub fn reach_down(&mut self, goal: [f32; 3]) -> usize {
        let g = V3::new(goal[0], goal[1], goal[2]);
        let from: Vec<(Key, V3)> = self
            .nodes
            .iter()
            .filter(|(_, n)| {
                flat(n.pos, g) <= REACH_DOWN_NEAR
                    && n.pos.y - g.y > FALL_DROP - STEP_UP
                    && n.pos.y - g.y <= DEEP_DROP + STEP_UP
            })
            .map(|(k, n)| (*k, n.pos))
            .collect();
        let mut made = 0;
        let mut landed: Vec<Key> = Vec::new();
        for (k, pos) in from {
            for (dx, dz) in DIRS {
                let l = ((dx * dx + dz * dz) as f32).sqrt();
                let (sx, sz) = (-dz as f32 / l * STEP * 0.5, dx as f32 / l * STEP * 0.5);
                let q = V3::new(pos.x + dx as f32 * STEP, pos.y, pos.z + dz as f32 * STEP);
                let half = V3::new(
                    pos.x + dx as f32 * STEP * 0.5,
                    pos.y,
                    pos.z + dz as f32 * STEP * 0.5,
                );
                let places = [
                    q,
                    V3::new(q.x + sx, q.y, q.z + sz),
                    V3::new(q.x - sx, q.y, q.z - sz),
                    half,
                ];
                let Some(at) = places.into_iter().find_map(|t| {
                    self.walk_off_by(pos, t, DEEP_DROP)
                        .filter(|at| pos.y - at.y > FALL_DROP && key_of(*at) != k)
                        .filter(|at| self.landing_safe(*at))
                }) else {
                    continue;
                };
                // (a fall onto a floor the grid already reaches leads nowhere new)
                let qk = key_of(at);
                if self.nodes.contains_key(&qk) && !landed.contains(&qk) {
                    continue;
                }
                if let std::collections::hash_map::Entry::Vacant(e) = self.nodes.entry(qk) {
                    landed.push(qk);
                    e.insert(Node {
                        pos: at,
                        links: Vec::new(),
                        expanded: false,
                    });
                    self.frontier.push_back(qk);
                }
                if let Some(n) = self.nodes.get_mut(&k) {
                    if !n.links.contains(&qk) {
                        n.links.push(qk);
                        made += 1;
                    }
                }
            }
        }
        if made > 0 {
            self.changes += 1;
        }
        made
    }

    /// BOT-184: whether every place a lattice step round the landing `at` of a deep walk off an edge (eight ways, at
    /// the landing's height) is out of danger or inside a wall: a body running off the edge flies on for its fall.
    fn landing_safe(&mut self, at: V3) -> bool {
        for (dx, dz) in DIRS {
            let l = ((dx * dx + dz * dz) as f32).sqrt();
            let p = V3::new(
                at.x + dx as f32 / l * STEP,
                at.y,
                at.z + dz as f32 / l * STEP,
            );
            self.probes += 1;
            if !self.world.overlaps(&self.shape, p)
                && in_danger(&self.world, &self.kill, self.dims, [p.x, p.y, p.z])
            {
                return false;
            }
        }
        true
    }

    /// BOT-189: whether a body landing at `at` lands in a dead end: a grid of the same world, body, kill and hazard
    /// volumes, ladders and rules seeded there (BOT-119's pit rule off) stops growing within `probes` probes while
    /// every node it holds lies within `span` units (flat) of `at`, so no way of the grid leads from there to the rest
    /// of the map. `false` where no node stands at `at` or the scratch grid still grows. Two Towers: the beams round
    /// the pool under the bridge (y -974), the ledge above them (y -702, z 1079) and the slot beside the tower's wall
    /// (x 2409..2440, y -318) close within 3..19 nodes; the bots that fell or escaped onto them stayed there 60..130 s
    /// with every plan closed. The verdict is kept per lattice place for this grid.
    // DC-DEFAULT: BOT-189 (proposed)
    pub fn dead_end(&self, at: [f32; 3], probes: u64, span: f32) -> bool {
        let k = key_of(V3::new(at[0], at[1], at[2]));
        if let Some(v) = self.dead_ends.lock().ok().and_then(|m| m.get(&k).copied()) {
            return v;
        }
        let v = self.grows_shut(at, probes, span);
        if let Ok(mut m) = self.dead_ends.lock() {
            m.insert(k, v);
        }
        v
    }

    fn grows_shut(&self, at: [f32; 3], probes: u64, span: f32) -> bool {
        let mut g = NavGrid::new(self.world.clone(), self.dims).without_pits();
        g.kill = self.kill.clone();
        g.hazard = self.hazard.clone();
        g.ladders = self
            .ladders
            .iter()
            .map(|(f, t, _)| (*f, *t, None))
            .collect();
        g.standable = self.standable;
        g.corners = self.corners;
        g.leaping = false;
        if !g.seed(at) {
            return false;
        }
        let c = V3::new(at[0], at[1], at[2]);
        while g.growing() && g.probes < probes {
            g.expand(200, Some(at));
            if g.nodes.values().any(|n| flat(n.pos, c) > span) {
                return false;
            }
        }
        !g.growing()
    }

    /// Whether the frontier still has places to look at.
    pub fn growing(&self) -> bool {
        !self.frontier.is_empty() || !self.leap_queue.is_empty()
    }

    /// The known node nearest to `p` within `within` units (3D), by key.
    fn nearest(&self, p: V3, within: f32) -> Option<Key> {
        self.nearest_where(p, within, |_| true)
    }

    /// BOT-131: the node a body standing at `f` is on: of the nodes within 1.5 lattice steps, by the flat distance
    /// plus twice the height difference, the first no more than [`STEP_UP`] above the body that it walks to straight,
    /// else the first no more than [`STEP_UP`] above it, else the nearest (3D). Before, the nearest node in 3D was
    /// taken, which may stand on a ledge or a stand beside the body: a bot under the edge of a raised floor planned
    /// from up there and got a way that leads nowhere for its body.
    // DC-DEFAULT: BOT-131 (proposed)
    fn start_node(&mut self, f: V3) -> Option<Key> {
        let mut near: Vec<(f32, Key, V3)> = self
            .nodes
            .iter()
            .filter(|(_, n)| dist(n.pos, f) <= STEP * 1.5)
            .map(|(k, n)| (flat(n.pos, f) + 2.0 * (n.pos.y - f.y).abs(), *k, n.pos))
            .collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let low: Vec<(Key, V3)> = near
            .iter()
            .filter(|x| x.2.y - f.y <= STEP_UP + 1.0)
            .map(|x| (x.1, x.2))
            .collect();
        for (k, q) in low.iter().take(4) {
            if self.walkable(f, *q) {
                return Some(*k);
            }
        }
        low.first()
            .map(|x| x.0)
            .or_else(|| self.nearest(f, STEP * 1.5))
    }

    /// The known node nearest to `p` within `within` units (3D) among those `allow` lets through.
    fn nearest_where(&self, p: V3, within: f32, allow: impl Fn(&Key) -> bool) -> Option<Key> {
        self.nodes
            .iter()
            .filter(|(k, _)| allow(k))
            .map(|(k, n)| (dist(n.pos, p), *k))
            .filter(|(d, _)| *d <= within)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|x| x.1)
    }

    /// BOT-117: a node at least `min` units (flat) from `from`, picked by `pick` among them (in key order, so the same
    /// grid and pick give the same node). `None` when no node is that far.
    // DC-DEFAULT: BOT-117 (proposed)
    pub fn far_node(&self, from: [f32; 3], min: f32, pick: u64) -> Option<[f32; 3]> {
        let f = V3::new(from[0], from[1], from[2]);
        let mut far: Vec<(Key, V3)> = self
            .nodes
            .iter()
            .filter(|(k, n)| flat(n.pos, f) >= min && !self.in_pit(k))
            .map(|(k, n)| (*k, n.pos))
            .collect();
        if far.is_empty() {
            return None;
        }
        far.sort_by_key(|x| x.0);
        let p = far[(pick % far.len() as u64) as usize].1;
        Some([p.x, p.y, p.z])
    }

    /// BOT-145: a node the grid's links lead to from the node the body at `from` stands on, at least `min` units
    /// (flat) from it, picked by `pick` among them (in key order); else the farthest such node. A bot that gives a
    /// goal up (it found no way there) walks somewhere it has a way to. `None` off the grid or when no link leads
    /// anywhere from there.
    // DC-DEFAULT: BOT-145 (proposed)
    pub fn reachable_far(&mut self, from: [f32; 3], min: f32, pick: u64) -> Option<[f32; 3]> {
        let f = V3::new(from[0], from[1], from[2]);
        let start = self.start_node(f)?;
        let mut seen = HashSet::from([start]);
        let mut q = VecDeque::from([start]);
        while let Some(k) = q.pop_front() {
            for l in &self.nodes[&k].links {
                if self.nodes.contains_key(l) && seen.insert(*l) {
                    q.push_back(*l);
                }
            }
        }
        seen.remove(&start);
        let mut far: Vec<(Key, V3)> = seen
            .iter()
            .map(|k| (*k, self.nodes[k].pos))
            .filter(|(_, p)| flat(*p, f) >= min)
            .collect();
        if far.is_empty() {
            let best = seen
                .iter()
                .map(|k| (flat(self.nodes[k].pos, f), *k))
                .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))?;
            far.push((best.1, self.nodes[&best.1].pos));
        }
        far.sort_by_key(|x| x.0);
        let p = far[(pick % far.len() as u64) as usize].1;
        Some([p.x, p.y, p.z])
    }

    /// BOT-159: the part of the grid a body at `from` is confined to: the nodes the links lead to from the node it
    /// stands on, when every one of them lies within `span` units (flat) of it (a pit, a deck, a trench) and is grown.
    /// `None` off the grid, when the part reaches farther or is not grown in full. A bot on such a part with no way to its goal takes a way off it
    /// that no link is (`dc-botclient` `evade::escape_move`).
    // DC-DEFAULT: BOT-159 (proposed)
    pub fn confined_part(&mut self, from: [f32; 3], span: f32) -> Option<Vec<[f32; 3]>> {
        let f = V3::new(from[0], from[1], from[2]);
        let start = self.start_node(f)?;
        let mut seen = HashSet::from([start]);
        let mut q = VecDeque::from([start]);
        while let Some(k) = q.pop_front() {
            // (a node not grown yet may have ways on: no island known)
            if flat(self.nodes[&k].pos, f) > span || !self.nodes[&k].expanded {
                return None;
            }
            for l in &self.nodes[&k].links {
                if self.nodes.contains_key(l) && seen.insert(*l) {
                    q.push_back(*l);
                }
            }
        }
        let mut part: Vec<Key> = seen.into_iter().collect();
        part.sort();
        Some(
            part.iter()
                .map(|k| {
                    let p = self.nodes[k].pos;
                    [p.x, p.y, p.z]
                })
                .collect(),
        )
    }

    /// BOT-143: the farthest known node (flat) from `from` that is no pit (the roam's fallback while no node lies
    /// [`far_node`]'s distance away: walking to the edge of a small grid grows it). `None` on an empty grid.
    // DC-DEFAULT: BOT-143 (proposed)
    pub fn farthest_node(&self, from: [f32; 3]) -> Option<[f32; 3]> {
        let f = V3::new(from[0], from[1], from[2]);
        self.nodes
            .iter()
            .filter(|(k, _)| !self.in_pit(k))
            .map(|(k, n)| (flat(n.pos, f), *k, n.pos))
            .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))
            .map(|x| [x.2.x, x.2.y, x.2.z])
    }

    /// BOT-143: a safe standing place for a point that may lie in the air, over a gap or in a hazard (a middle of
    /// players): of the known nodes within `within` units (flat) of `p` that are no pit, the one with the least flat
    /// distance plus twice the height difference (the grid keeps its nodes out of kill and hazard volumes). `None`
    /// when no such node is known.
    // DC-DEFAULT: BOT-143 (proposed)
    pub fn safe_node(&self, p: [f32; 3], within: f32) -> Option<[f32; 3]> {
        let c = V3::new(p[0], p[1], p[2]);
        self.nodes
            .iter()
            .filter(|(k, n)| flat(n.pos, c) <= within && !self.in_pit(k))
            .map(|(k, n)| (flat(n.pos, c) + 2.0 * (n.pos.y - c.y).abs(), *k, n.pos))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|x| [x.2.x, x.2.y, x.2.z])
    }

    /// BOT-225: whether the standing body at `p` touches a volume that hurts (the grid's hazard volumes).
    pub fn hurts(&self, p: [f32; 3]) -> bool {
        !self.hazard.is_empty() && self.in_hazard(V3::new(p[0], p[1], p[2]))
    }

    /// BOT-225: the place to leave a hurting volume for: of the known nodes within `within` units (flat) of `p` that
    /// are no pit and whose standing body touches no hazard volume at all, the one with the least flat distance plus
    /// twice the height difference, leaving out the nodes within [`CLEAR_SKIP`] of a place in `skip` (a goal given
    /// up). [`Self::safe_node`] also takes a node inside a volume (BOT-154 keeps nodes there), so a bot hurt in a
    /// strip of gas walked to the node beside it, still in the gas, and stood there until it died.
    // DC-DEFAULT: BOT-225 (proposed)
    pub fn clear_node(&self, p: [f32; 3], within: f32, skip: &[[f32; 3]]) -> Option<[f32; 3]> {
        let c = V3::new(p[0], p[1], p[2]);
        let skipped = |q: V3| {
            skip.iter()
                .any(|s| flat(q, V3::new(s[0], s[1], s[2])) <= CLEAR_SKIP)
        };
        self.nodes
            .iter()
            .filter(|(k, n)| flat(n.pos, c) <= within && !self.in_pit(k))
            .filter(|(_, n)| !self.in_hazard(n.pos) && !skipped(n.pos))
            .map(|(k, n)| (flat(n.pos, c) + 2.0 * (n.pos.y - c.y).abs(), *k, n.pos))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|x| [x.2.x, x.2.y, x.2.z])
    }

    /// Whether a ray from `a` reaches `b` through the world.
    fn sees(&self, a: V3, b: V3) -> bool {
        self.world.ray(a, b).is_none_or(|h| h.t >= 0.999)
    }

    /// The known node nearest to `p` within `within` units (3D) whose centre sees `p` (a ray through the world).
    // DC-DEFAULT: BOT-112 (proposed)
    fn nearest_in_sight(&self, p: V3, within: f32, allow: impl Fn(&Key) -> bool) -> Option<Key> {
        let mut near: Vec<(f32, Key, V3)> = self
            .nodes
            .iter()
            .filter(|(k, _)| allow(k))
            .map(|(k, n)| (dist(n.pos, p), *k, n.pos))
            .filter(|(d, _, _)| *d <= within)
            .collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        near.into_iter()
            .find(|(_, _, q)| self.sees(*q, p))
            .map(|x| x.1)
    }

    /// BOT-113: gives up the link from the node the bot stands at (nearest to `from`) that leads most directly
    /// toward `toward`: the body made no way along it. `false` when the bot stands off the grid.
    // DC-DEFAULT: BOT-113 (proposed)
    pub fn ban_step(&mut self, from: [f32; 3], toward: [f32; 3]) -> bool {
        let f = V3::new(from[0], from[1], from[2]);
        let Some(k) = self.start_node(f) else {
            return false;
        };
        let (dx, dz) = (toward[0] - f.x, toward[2] - f.z);
        let dl = (dx * dx + dz * dz).sqrt().max(1e-3);
        let here = self.nodes[&k].pos;
        let best = self.nodes[&k]
            .links
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                let q = self.nodes.get(l)?.pos;
                let (lx, lz) = (q.x - here.x, q.z - here.z);
                let ll = (lx * lx + lz * lz).sqrt().max(1e-3);
                Some((i, (lx * dx + lz * dz) / (ll * dl)))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1));
        match best {
            Some((i, _)) => {
                self.nodes.get_mut(&k).unwrap().links.remove(i);
                self.changes += 1;
                true
            }
            None => false,
        }
    }

    /// A* from the node nearest `from` to the node chosen for `to` (as [`Self::path`] describes); the node positions
    /// from the start node on. With `partial`, a goal the search cannot reach gives the way to the node it reached
    /// nearest to the goal (when that is a lattice step nearer than the start).
    fn search(&mut self, from: [f32; 3], to: [f32; 3], partial: bool) -> Option<Vec<V3>> {
        let (f, t) = (
            V3::new(from[0], from[1], from[2]),
            V3::new(to[0], to[1], to[2]),
        );
        self.refresh_escape();
        self.closed = false;
        let start = self.start_node(f)?;
        // BOT-119: a bot out of the pits plans no way into one (a drop in, nothing out), nor ends its way there
        let avoid = !self.in_pit(&start);
        let allow = |k: &Key| !avoid || !self.in_pit(k);
        // BOT-154: whether the way starts in a hazard volume
        let start_hurt = self.hazard.is_empty() || self.in_hazard(self.nodes[&start].pos);
        // the goal node: the known node nearest to the goal (a far goal in unknown ground gets the closest edge);
        // BOT-112: of the nodes near the goal one it can see, not the one behind the wall it stands at (that way two
        // bots each walk to their side of a wall and stand there)
        let goal = self
            .nearest_in_sight(t, STEP * 3.0, allow)
            .or_else(|| self.nearest_where(t, f32::MAX, allow))?;
        // (a partial search goes on: it finds whether a way leads nearer, or none does at all)
        if !partial
            && dist(self.nodes[&goal].pos, t) > STEP * 1.5
            && dist(self.nodes[&goal].pos, t) >= dist(f, t)
        {
            return None;
        }
        let h = |k: Key| {
            let p = self.nodes[&k].pos;
            flat(p, self.nodes[&goal].pos) + (p.y - self.nodes[&goal].pos.y).abs()
        };
        let mut open = BinaryHeap::new();
        let mut g: HashMap<Key, f32> = HashMap::new();
        let mut came: HashMap<Key, Key> = HashMap::new();
        let mut closed: HashSet<Key> = HashSet::new();
        g.insert(start, 0.0);
        open.push(Open {
            f: h(start),
            key: start,
        });
        let mut found = false;
        let mut best = (h(start), start);
        // BOT-139: a partial search whose goal node lies far from the goal goes on over the whole part of the grid
        // the start is in (the frontier places it reaches are where a way on can be grown)
        let far = partial && dist(self.nodes[&goal].pos, t) > STEP * 1.5;
        while let Some(Open { key, .. }) = open.pop() {
            if key == goal {
                found = true;
                if !far {
                    break;
                }
            }
            // (at most FAR_CLOSED places in all: the cost of a plan stays bounded on a large grid)
            if found && closed.len() >= FAR_CLOSED {
                break;
            }
            if !closed.insert(key) {
                continue;
            }
            let hk = h(key);
            if hk < best.0 {
                best = (hk, key);
            }
            let (pos, links) = {
                let n = &self.nodes[&key];
                (n.pos, n.links.clone())
            };
            let gk = g[&key];
            for l in links {
                if closed.contains(&l) || !allow(&l) {
                    continue;
                }
                // BOT-278: a knife gap jump only for a body that can draw a knife
                if !self.knife && self.knife_leaps.contains(&(key, l)) {
                    continue;
                }
                let Some(ln) = self.nodes.get(&l) else {
                    continue;
                };
                // BOT-119: a fall of more than STEP_DOWN costs extra (a way down a stair or a short drop wins)
                let fall = if self.jumps.contains(&(key, l))
                    || self.climbs.contains(&(key, l))
                    || self.leaps.contains(&(key, l))
                {
                    // BOT-132: a jump or a ladder costs extra too (a way round on foot wins when it is not much
                    // longer)
                    JUMP_COST
                } else if pos.y - ln.pos.y > STEP_DOWN {
                    FALL_COST
                } else {
                    0.0
                };
                // BOT-154: no step into a hazard volume, unless the way starts in one (a bot in one walks out)
                if !start_hurt && self.in_hazard(ln.pos) && !self.in_hazard(pos) {
                    continue;
                }
                let ng = gk + dist(pos, ln.pos) + fall;
                if g.get(&l).is_none_or(|old| ng < *old) {
                    g.insert(l, ng);
                    came.insert(l, key);
                    open.push(Open {
                        f: ng + h(l),
                        key: l,
                    });
                }
            }
        }
        // BOT-139: the frontier places this search reached and the cost of the way to each (growth toward the goal
        // takes them in A* order: a way that first leads away from the goal, to a drop or a stair, is grown too)
        let h_start = h(start);
        if partial {
            self.reach.clear();
            self.reach_heap.clear();
            self.reach_to = Some(t);
            for (k, c) in &g {
                self.reach_add(*k, *c);
            }
        }
        self.closed = if found {
            // the goal node reached lies far from the goal: whether the part of the grid the start is in is grown
            partial && dist(self.nodes[&goal].pos, t) > STEP * 1.5 && self.grown_from(start)
        } else {
            closed.iter().all(|k| self.nodes[k].expanded)
        };
        let end = match found {
            true => goal,
            // FT-S11: the reachable node nearest to the goal, a lattice step nearer than the start
            false if partial && best.0 < h_start - STEP => best.1,
            false => return None,
        };
        let mut keys = vec![end];
        let mut k = end;
        while let Some(p) = came.get(&k) {
            keys.push(*p);
            k = *p;
        }
        keys.reverse();
        Some(keys.iter().map(|k| self.nodes[k].pos).collect())
    }

    /// Whether every node reachable from `start` over the links is grown (no way out of there remains to be found).
    fn grown_from(&self, start: Key) -> bool {
        let mut seen = HashSet::from([start]);
        let mut q = VecDeque::from([start]);
        while let Some(k) = q.pop_front() {
            let Some(n) = self.nodes.get(&k) else {
                continue;
            };
            if !n.expanded {
                return false;
            }
            for l in &n.links {
                if seen.insert(*l) {
                    q.push_back(*l);
                }
            }
        }
        true
    }

    /// A path of positions from `from` to `to` over the grid (the first entry is the first waypoint, the last is
    /// the known node nearest to `to`). `None` when `from` is off the grid or nothing reachable lies near `to`.
    /// The way is pulled straight: a waypoint is dropped when the one after it is walkable from the one before.
    pub fn path(&mut self, from: [f32; 3], to: [f32; 3]) -> Option<Vec<[f32; 3]>> {
        let pts = self.search(from, to, false)?;
        // string pulling
        let mut out = Vec::new();
        let mut i = 0;
        while i < pts.len() {
            let mut j = i + 1;
            while j + 1 < pts.len()
                && self.walkable(pts[i], pts[j + 1])
                && self.supported(pts[i], pts[j + 1])
            {
                j += 1;
            }
            if j < pts.len() {
                out.push(pts[j]);
            }
            i = j;
        }
        if out.is_empty() {
            out.push(pts[pts.len() - 1]);
        }
        Some(out.into_iter().map(|p| [p.x, p.y, p.z]).collect())
    }
}

impl NavGrid {
    /// The way over the grid from `from` toward `to` as lattice nodes, not pulled straight (the first entry is the
    /// first node after the start node; the start node alone when the start is the goal node), for a follower that
    /// takes its shortcuts itself as it goes ([`Self::shortcut`]). Unlike [`Self::path`], a goal the grid does not
    /// connect to yet gives the way to the reachable node nearest to it (when that is a lattice step nearer than the
    /// start). `None` when `from` is off the grid or no way leads nearer.
    // DC-DEFAULT: FT-S11 (proposed)
    pub fn route(&mut self, from: [f32; 3], to: [f32; 3]) -> Option<Vec<[f32; 3]>> {
        let pts = self.search(from, to, true)?;
        let skip = usize::from(pts.len() > 1);
        Some(pts[skip..].iter().map(|p| [p.x, p.y, p.z]).collect())
    }

    /// The farthest of the first `ahead` entries of `pts` the body standing at `from` walks to straight (the sweep
    /// is free and the floor carries it all along, as [`Self::path`] pulls its way); 0 when none farther than the
    /// first. Tried from the farthest down, so an open way costs one test.
    // DC-DEFAULT: FT-S11 (proposed)
    pub fn shortcut(&mut self, from: [f32; 3], pts: &[[f32; 3]], ahead: usize) -> usize {
        let f = V3::new(from[0], from[1], from[2]);
        let mut n = pts.len().min(ahead);
        // BOT-139: no shortcut past the top of a jump (a rise of more than a step from the point before): the body
        // steers at the ledge it jumps onto, not past it (a thin railing passes the floor test of a straight leg)
        let mut last = from[1];
        for (i, p) in pts.iter().enumerate().take(n) {
            if p[1] - last > STEP_UP + 1.0 {
                n = i + 1;
                break;
            }
            last = p[1];
        }
        for i in (1..n).rev() {
            let p = V3::new(pts[i][0], pts[i][1], pts[i][2]);
            if (p.y - f.y).abs() <= CLIMB_MAX && self.walkable(f, p) && self.supported(f, p) {
                return i;
            }
        }
        0
    }

    /// Whether the body standing at `a` walks straight to the standing place `b` by the grid's test (the half-raised
    /// body sweeps free; a sweep passes a polygon from its back).
    pub fn clear_way(&mut self, a: [f32; 3], b: [f32; 3]) -> bool {
        self.walkable(V3::new(a[0], a[1], a[2]), V3::new(b[0], b[1], b[2]))
    }

    /// Whether a ray from `a` reaches `b` through the world (BOT-121: the end of a way is the target's place only
    /// when it sees the target, not from the other side of a wall).
    pub fn in_sight(&self, a: [f32; 3], b: [f32; 3]) -> bool {
        self.sees(V3::new(a[0], a[1], a[2]), V3::new(b[0], b[1], b[2]))
    }

    /// Whether the body fits at `p` (the world does not overlap it).
    pub fn fits(&self, p: [f32; 3]) -> bool {
        !self.world.overlaps(&self.shape, V3::new(p[0], p[1], p[2]))
    }

    /// The standing place a body standing at `from` reaches when it walks at most `stride` units (flat) toward
    /// `toward`: the body raised by `rise` moves level (each end unraised where the raised body does not fit), then
    /// it stands on the floor below, at most `rise` above `from` and at most [`FALL_DROP`] below it, on standable
    /// floor, out of the kill volumes and not inside the world. `None` when the way is blocked (or leads off an
    /// edge higher than that). A kinematic mover that moves only by it never stands inside geometry.
    // DC-DEFAULT: FT-S11 (proposed)
    pub fn walk(
        &mut self,
        from: [f32; 3],
        toward: [f32; 3],
        stride: f32,
        rise: f32,
    ) -> Option<[f32; 3]> {
        let a = V3::new(from[0], from[1], from[2]);
        let (dx, dz) = (toward[0] - a.x, toward[2] - a.z);
        let l = (dx * dx + dz * dz).sqrt();
        if l < 1e-3 || stride <= 0.0 {
            return None;
        }
        let s = stride.min(l);
        let q = V3::new(a.x + dx / l * s, a.y, a.z + dz / l * s);
        // the floor at the place: from `rise` above (lower where the body does not fit there: a way down under a low
        // ceiling, BOT-112) down to a fall's depth below
        self.probes += 1;
        let top = [rise, STEP_UP * 0.5, 0.0, -STEP_UP * 0.5]
            .into_iter()
            .map(|up| V3::new(q.x, q.y + up, q.z))
            .find(|t| !self.world.overlaps(&self.shape, *t))?;
        let low = V3::new(q.x, a.y - FALL_DROP, q.z);
        let hit = self.world.sweep(&self.shape, top, low)?;
        if hit.face_normal.y < self.standable {
            return None;
        }
        let at = top + (low - top) * hit.t;
        if at.y > a.y + rise + 1.0
            || self.world.overlaps(&self.shape, at)
            || self.kill.iter().any(|v| v.touches(&self.shape, at))
        {
            return None;
        }
        let way = if a.y - at.y > STEP_UP {
            // a drop (BOT-119's walk off an edge): the body moves level to above the place, then falls
            !self.world.overlaps(&self.shape, q) && self.lifted_clear(a, q, STEP_UP * 0.5)
        } else {
            // the grid's walk (a door's header lets the half-raised body by), else the body raised by the whole
            // rise moves level and sets down (a step a short stride does not climb diagonally)
            self.lifted_clear(a, at, STEP_UP * 0.5) || self.lifted_clear(a, q, rise)
        };
        way.then_some([at.x, at.y, at.z])
    }

    /// Whether the last [`Self::route`] (or [`Self::path`]) did not reach its goal although every node reachable from
    /// its start is grown: on this world no way leads from there to the goal (a pen, a vantage island).
    // DC-DEFAULT: FT-S11 (proposed)
    pub fn last_way_closed(&self) -> bool {
        self.closed
    }

    /// A standing place for a body at `p` that does not fit there (stuck in a wall, spawned in a crate): the place
    /// itself when the body stands there, else the nearest of the places on rings of 16..`reach` units around it
    /// (eight directions each) where it stands outside what holds it, else the nearest such grid node within `reach`.
    /// Outside: the body cannot sweep from there back to `p` (it meets the face it was stuck in); a place inside the
    /// same solid lets the sweep through, since a sweep passes faces from their back.
    // DC-DEFAULT: FT-S11 (proposed)
    pub fn free_place(&mut self, p: [f32; 3], reach: f32) -> Option<[f32; 3]> {
        let c = V3::new(p[0], p[1], p[2]);
        if let Some(at) = self.stand(c) {
            return Some([at.x, at.y, at.z]);
        }
        let mut r = 16.0;
        while r <= reach {
            for (dx, dz) in DIRS {
                let l = ((dx * dx + dz * dz) as f32).sqrt();
                let q = V3::new(c.x + dx as f32 / l * r, c.y, c.z + dz as f32 / l * r);
                if let Some(at) = self.stand(q).filter(|at| self.outside(*at, c)) {
                    return Some([at.x, at.y, at.z]);
                }
            }
            r += 16.0;
        }
        let mut near: Vec<(f32, V3)> = self
            .nodes
            .values()
            .map(|n| (dist(n.pos, c), n.pos))
            .filter(|(d, _)| *d <= reach)
            .collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        let n = near
            .into_iter()
            .map(|x| x.1)
            .find(|q| self.outside(*q, c))?;
        Some([n.x, n.y, n.z])
    }

    /// Whether the body standing at `q` meets something when it sweeps to `c` (it is outside what holds a body at
    /// `c`).
    fn outside(&mut self, q: V3, c: V3) -> bool {
        self.probes += 1;
        self.world
            .sweep(&self.shape, q, c)
            .is_some_and(|h| h.t < 0.999)
    }
}

/// The waypoints a bot follows (BOT-93): the current path to its goal and when it was planned.
#[derive(Debug, Default)]
pub struct Route {
    pub points: Vec<[f32; 3]>,
    pub goal: Option<[f32; 3]>,
    pub planned_at: Option<u32>,
    pub replans: u32,
    /// The flat distance to the first waypoint when the plan was made (the off-route check's reference).
    leg: f32,
    /// BOT-113: the least length of the way left (to the first waypoint, then along the waypoints) and when the bot
    /// last got it shorter, and the goal then (a goal that moves far starts the count again).
    progress: Option<(f32, u32, [f32; 3])>,
    /// BOT-113: until when the grid gives no way (the greedy way-finder explores past the grid's edge).
    greedy_until: Option<u32>,
    /// BOT-113: the links given up because the body made no way along them.
    pub stuck: u32,
}

/// The way left must get [`ROUTE_PROGRESS`] shorter within this time, or the step toward the first waypoint is
/// given up (a link the grid found that the body cannot walk: a ledge, a narrow ramp, a low beam).
// DC-DEFAULT: BOT-113 (proposed) 2500 ms
pub const ROUTE_STUCK_MS: u32 = 2500;
/// How much shorter the way left must get to count as progress.
// DC-DEFAULT: BOT-113 (proposed) 32 units
pub const ROUTE_PROGRESS: f32 = 32.0;
/// A goal that moved this far starts the progress count again (a chased player runs away).
// DC-DEFAULT: BOT-113 (proposed) 512 units
pub const PROGRESS_GOAL_MOVED: f32 = 512.0;
/// How long the greedy way-finder explores once the bot stands at the grid's end short of its goal.
// DC-DEFAULT: BOT-113 (proposed) 3000 ms
pub const EDGE_GREEDY_MS: u32 = 3000;

/// Replan this often even while on course, ms.
pub const REPLAN_MS: u32 = 800;
/// A goal that moved more than this gets a new plan.
pub const GOAL_MOVED: f32 = 128.0;
/// Off the next segment by more than this: a new plan.
pub const OFF_ROUTE: f32 = 160.0;

impl Route {
    /// The next waypoint toward `goal` from `pos` (planning or re-planning on the grid when due); `None` when the
    /// grid has no way (the caller falls back to the greedy way-finder).
    pub fn next(
        &mut self,
        nav: &mut NavGrid,
        now: u32,
        pos: [f32; 3],
        goal: [f32; 3],
    ) -> Option<[f32; 3]> {
        let p = V3::new(pos[0], pos[1], pos[2]);
        if self
            .greedy_until
            .is_some_and(|t| (now.wrapping_sub(t) as i32) < 0)
        {
            return None;
        }
        self.greedy_until = None;
        // drop the waypoints already reached
        while self
            .points
            .first()
            .is_some_and(|w| flat(p, V3::new(w[0], w[1], w[2])) <= REACHED)
        {
            self.points.remove(0);
            self.leg = self
                .points
                .first()
                .map_or(0.0, |w| flat(p, V3::new(w[0], w[1], w[2])));
        }
        let moved = self.goal.is_none_or(|g| {
            flat(
                V3::new(g[0], g[1], g[2]),
                V3::new(goal[0], goal[1], goal[2]),
            ) > GOAL_MOVED
        });
        let stale = self
            .planned_at
            .is_none_or(|t| now.wrapping_sub(t) >= REPLAN_MS);
        // off route: farther from the next waypoint than when the leg began, by a margin
        let off = self
            .points
            .first()
            .is_some_and(|w| flat(p, V3::new(w[0], w[1], w[2])) > self.leg + OFF_ROUTE);
        if moved || stale || off || self.points.is_empty() {
            match nav.path(pos, goal) {
                Some(pts) => {
                    let end = pts[pts.len() - 1];
                    // short of the goal: far from it, or behind a wall from it (the grid has not grown to its side)
                    let (e, gv) = (
                        V3::new(end[0], end[1], end[2]),
                        V3::new(goal[0], goal[1], goal[2]),
                    );
                    let short =
                        flat(e, gv) > STEP * 1.5 || (flat(e, gv) > REACHED && !nav.sees(e, gv));
                    self.points = pts;
                    self.goal = Some(goal);
                    self.planned_at = Some(now);
                    self.replans += 1;
                    while self
                        .points
                        .first()
                        .is_some_and(|w| flat(p, V3::new(w[0], w[1], w[2])) <= REACHED)
                    {
                        self.points.remove(0);
                    }
                    self.leg = self
                        .points
                        .first()
                        .map_or(0.0, |w| flat(p, V3::new(w[0], w[1], w[2])));
                    // BOT-113: at the grid's end short of the goal: the greedy way-finder explores for a while (the
                    // places it walks seed the grid further)
                    if short && self.points.is_empty() {
                        self.greedy_until = Some(now.wrapping_add(EDGE_GREEDY_MS));
                        self.progress = None;
                        return None;
                    }
                }
                None => {
                    self.points.clear();
                    self.goal = None;
                    self.planned_at = Some(now);
                    // BOT-113: no way on the grid (off it, or at its end nearest the goal): the greedy way-finder
                    // walks for a while (a plan each tick made the bot walk back to the grid's end and stand there)
                    self.greedy_until = Some(now.wrapping_add(EDGE_GREEDY_MS));
                    self.progress = None;
                    return None;
                }
            }
        }
        let wp = self.points.first().copied()?;
        // BOT-113: the way left (to the first waypoint, then along the plan) must get shorter
        let mut left = flat(p, V3::new(wp[0], wp[1], wp[2]));
        for w in self.points.windows(2) {
            left += flat(
                V3::new(w[0][0], w[0][1], w[0][2]),
                V3::new(w[1][0], w[1][1], w[1][2]),
            );
        }
        let far = |g: [f32; 3]| {
            flat(
                V3::new(g[0], g[1], g[2]),
                V3::new(goal[0], goal[1], goal[2]),
            ) > PROGRESS_GOAL_MOVED
        };
        match self.progress {
            Some((_, _, g)) if far(g) => self.progress = Some((left, now, goal)),
            Some((best, _, _)) if left < best - ROUTE_PROGRESS => {
                self.progress = Some((left, now, goal))
            }
            Some((_, at, _)) if now.wrapping_sub(at) >= ROUTE_STUCK_MS => {
                nav.ban_step(pos, wp);
                self.stuck += 1;
                self.progress = None;
                self.points.clear();
                self.planned_at = None;
                return None;
            }
            Some(_) => {}
            None => self.progress = Some((left, now, goal)),
        }
        Some(wp)
    }

    /// BOT-113: the body made no way toward the first waypoint (the session's walk check): the step toward it is given
    /// up and the next call plans again.
    // DC-DEFAULT: BOT-113 (proposed)
    pub fn give_up_step(&mut self, nav: &mut NavGrid, pos: [f32; 3]) {
        if let Some(wp) = self.points.first().copied() {
            nav.ban_step(pos, wp);
            self.stuck += 1;
        }
        self.progress = None;
        self.points.clear();
        self.planned_at = None;
    }

    pub fn clear(&mut self) {
        self.points.clear();
        self.goal = None;
        self.planned_at = None;
        self.progress = None;
        self.greedy_until = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testworld::{cupped, solid_box, walled};

    fn grow(nav: &mut NavGrid, max_probes: u64, toward: Option<[f32; 3]>) {
        while nav.growing() && nav.probes < max_probes {
            nav.expand(BUDGET, toward);
        }
    }

    /// A floor at y = 0 and a slope rising toward -z over z 200..0 at `deg` degrees (x -200..200).
    fn sloped(deg: f32) -> Arc<CollisionWorld> {
        let h = 200.0 * deg.to_radians().tan();
        let v = V3::new;
        let slope = dc_sim::CollModel::from_polys(&[dc_sim::ConvexPoly::from_corners(
            vec![
                v(-200.0, h, 0.0),
                v(-200.0, 0.0, 200.0),
                v(200.0, 0.0, 200.0),
                v(200.0, h, 0.0),
            ],
            dc_sim::SURF_SOLID,
        )]);
        let models = vec![
            solid_box([-5000.0, -64.0, -5000.0], [5000.0, 0.0, 5000.0]),
            slope,
        ];
        Arc::new(CollisionWorld::from_parts(models, &[]))
    }

    /// BOT-118: no node stands on a slope the mover slides down (steeper than 45 degrees); a walkable ramp keeps its
    /// nodes. Before, a node stood wherever the body fit, so routes led over steep slopes into crevices where the
    /// body was never on the ground (no walking, no stuck jump).
    #[test]
    fn no_node_stands_on_a_slope_the_mover_slides_down() {
        for (deg, standable) in [(60.0f32, false), (30.0, true)] {
            let h = 200.0 * deg.to_radians().tan();
            let mut nav = NavGrid::new(sloped(deg), [16.0, 40.0, 16.0]);
            // over the middle of the slope (z 100: the surface at h / 2)
            assert_eq!(
                nav.seed([0.0, h / 2.0 + 41.0, 100.0]),
                standable,
                "{deg} degrees"
            );
            assert!(nav.seed([0.0, 40.0, 800.0]), "the floor");
        }
    }

    /// BOT-225: a bot in a strip of gas (x -100..300 over a plain floor) leaves for a node outside every hurting
    /// volume; the plain safe node beside it lies in the gas. A leave goal given up is not picked again.
    #[test]
    fn the_leave_goal_lies_outside_every_hurting_volume() {
        let floor = vec![solid_box([-5000.0, -64.0, -5000.0], [5000.0, 0.0, 5000.0])];
        let world = Arc::new(CollisionWorld::from_parts(floor, &[]));
        let gas = ConvexVolume::from_box(
            V3::new(-100.0, -10.0, -2000.0),
            V3::new(300.0, 96.0, 2000.0),
        );
        let mut nav = NavGrid::new(world, [16.0, 40.0, 16.0]).with_hazard_volumes(vec![gas]);
        let at = [0.0, 40.0, 0.0];
        assert!(nav.seed(at));
        grow(&mut nav, 80_000, None);
        assert!(nav.hurts(at), "the bot stands in the gas");
        let plain = nav.safe_node(at, 900.0).expect("a safe node");
        assert!(
            nav.hurts(plain),
            "the plain safe node is in the gas: {plain:?}"
        );
        let out = nav.clear_node(at, 900.0, &[]).expect("a clear node");
        assert!(!nav.hurts(out), "{out:?}");
        // the gas edge nearest the bot is the west one (x -100, 100 away; the east one is 300 away)
        assert!(out[0] < -100.0 - 15.0 && out[0] > -220.0, "{out:?}");
        let next = nav
            .clear_node(at, 900.0, &[out])
            .expect("the next clear node");
        assert!(
            !nav.hurts(next) && flat(V3::from_array(next), V3::from_array(out)) > CLEAR_SKIP,
            "{next:?}"
        );
        // no clear node within reach: none
        assert_eq!(nav.clear_node(at, 50.0, &[]), None);
        // a world without hurting volumes: nothing hurts
        assert!(!NavGrid::new(
            Arc::new(CollisionWorld::from_parts(
                vec![solid_box([-500.0, -64.0, -500.0], [500.0, 0.0, 500.0])],
                &[]
            )),
            [16.0, 40.0, 16.0]
        )
        .hurts(at));
    }

    /// A floor at y = 0 with a crate (x -100..100, z 1000..1200, 100 high) and a pit (x 500..700, z 500..700, its
    /// floor 100 below, sheer sides: no way out).
    fn crate_and_pit() -> Arc<CollisionWorld> {
        let models = vec![
            solid_box([-5000.0, -200.0, -5000.0], [5000.0, 0.0, 500.0]),
            solid_box([-5000.0, -200.0, 700.0], [5000.0, 0.0, 5000.0]),
            solid_box([-5000.0, -200.0, 500.0], [500.0, 0.0, 700.0]),
            solid_box([700.0, -200.0, 500.0], [5000.0, 0.0, 700.0]),
            solid_box([500.0, -264.0, 500.0], [700.0, -100.0, 700.0]),
            solid_box([-100.0, 0.0, 1000.0], [100.0, 100.0, 1200.0]),
        ];
        Arc::new(CollisionWorld::from_parts(models, &[]))
    }

    /// BOT-119: a bot on a crate top (it got there by a jump, a fall or a spawn) has a way down on the grid: before,
    /// the straight sweep of a drop met the crate's edge and a drop of more than 96 was no link, so the top was an
    /// island and the plan kept the bot there.
    #[test]
    fn a_crate_top_has_a_way_down() {
        let mut nav = NavGrid::new(crate_and_pit(), [16.0, 40.0, 16.0]);
        assert!(nav.seed([0.0, 40.0, 0.0]), "home");
        assert!(nav.seed([0.0, 140.0, 1100.0]), "the crate top");
        grow(&mut nav, 60_000, None);
        let p = nav
            .path([0.0, 140.0, 1100.0], [0.0, 40.0, 0.0])
            .expect("a way off the crate");
        let last = p[p.len() - 1];
        assert!(
            last[1] < 60.0 && flat(V3::new(last[0], 0.0, last[2]), V3::ZERO) <= STEP * 1.5,
            "{p:?}"
        );
    }

    /// BOT-184: a goal on the floor of a pit 250 deep (a fall the grid's growth does not take) has no node by it;
    /// the deep falls toward it link the rim to the pit floor and the grid grows over it. A goal no node 200..290
    /// above has no fall made.
    #[test]
    fn deep_falls_toward_a_goal_in_a_deep_pit() {
        let models = vec![
            solid_box([-1200.0, -400.0, -1200.0], [1200.0, 0.0, 500.0]),
            solid_box([-1200.0, -400.0, 900.0], [1200.0, 0.0, 1200.0]),
            solid_box([-1200.0, -400.0, 500.0], [500.0, 0.0, 900.0]),
            solid_box([900.0, -400.0, 500.0], [1200.0, 0.0, 900.0]),
            solid_box([500.0, -400.0, 500.0], [900.0, -250.0, 900.0]),
        ];
        let world = Arc::new(CollisionWorld::from_parts(models, &[]));
        let mut nav = NavGrid::new(world, [16.0, 40.0, 16.0]);
        assert!(nav.seed([0.0, 40.0, 0.0]));
        grow(&mut nav, 200_000, None);
        assert!(!nav.growing());
        assert!(
            nav.nodes.values().all(|n| n.pos.y > -100.0),
            "no fall of 250 grown"
        );
        assert_eq!(
            nav.reach_down([0.0, 45.0, 1100.0]),
            0,
            "a goal on the floor"
        );
        let goal = [700.0, -205.0, 700.0];
        assert!(nav.reach_down(goal) > 0);
        assert!(nav.growing());
        grow(&mut nav, 200_000, None);
        assert!(nav
            .links_near(goal, 64.0)
            .iter()
            .any(|n| (n.0[1] - goal[1]).abs() < 10.0));
        // (a second call makes no fall again)
        assert_eq!(nav.reach_down(goal), 0);
    }

    /// BOT-119: no plan leads into a pit the body cannot leave (a walk off its edge leads in, nothing out), not even
    /// for a goal inside it: the plan ends at its rim.
    #[test]
    fn no_plan_leads_into_a_pit() {
        let mut nav = NavGrid::new(crate_and_pit(), [16.0, 40.0, 16.0]);
        assert!(nav.seed([0.0, 40.0, 0.0]));
        grow(&mut nav, 60_000, None);
        assert!(
            nav.nodes.values().any(|n| n.pos.y < -50.0),
            "the grid knows the pit floor"
        );
        if let Some(p) = nav.path([0.0, 40.0, 0.0], [600.0, -60.0, 600.0]) {
            assert!(p.iter().all(|w| w[1] > -50.0), "{p:?}");
        }
        // a bot that fell in still gets a plan inside it
        let inside = nav.path([600.0, -60.0, 600.0], [560.0, -60.0, 650.0]);
        assert!(inside.is_some());
    }

    #[test]
    fn the_grid_grows_over_the_floor_and_stops_at_walls() {
        let mut nav = NavGrid::new(walled(), [16.0, 40.0, 16.0]);
        assert!(nav.seed([0.0, 40.0, 0.0]));
        assert!(!nav.seed([0.0, 40.0, 0.0]), "known");
        grow(&mut nav, 30_000, Some([0.0, 40.0, 900.0]));
        assert!(nav.len() > 200, "{} nodes", nav.len());
        // no node inside the wall slab (x -400..400, z 580..620): every body of the grid stands free of it
        assert!(nav
            .nodes
            .values()
            .all(|n| !nav.world.overlaps(&nav.shape, n.pos)
                && !(n.pos.x.abs() < 400.0 && (580.0..620.0).contains(&n.pos.z))));
        // a path from the start to the far side of the wall goes around it
        let p = nav
            .path([0.0, 40.0, 0.0], [0.0, 40.0, 900.0])
            .expect("a path");
        assert!(p.len() >= 2, "{p:?}");
        assert!(
            p.iter().any(|w| w[0].abs() > 400.0),
            "around the wall: {p:?}"
        );
        let last = p[p.len() - 1];
        assert!(
            flat(
                V3::new(last[0], last[1], last[2]),
                V3::new(0.0, 40.0, 900.0)
            ) <= STEP * 1.5
        );
    }

    #[test]
    fn a_route_out_of_the_cup_leads_away_from_the_goal_first() {
        let mut nav = NavGrid::new(cupped(), [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 40_000, Some([0.0, 40.0, 1500.0]));
        let mut r = Route::default();
        let wp = r
            .next(&mut nav, 0, [0.0, 40.0, 0.0], [0.0, 40.0, 1500.0])
            .expect("a way out");
        // the first waypoint is not through the back wall (z 300): it heads out of the cup (-z) or to a side
        assert!(wp[2] < 300.0, "{wp:?}");
        assert!(r.points.len() >= 2, "{:?}", r.points);
        // the same plan is kept until it is stale or the goal moves
        let again = r.next(&mut nav, 100, [0.0, 40.0, 0.0], [0.0, 40.0, 1500.0]);
        assert_eq!(again, Some(wp));
        assert_eq!(r.replans, 1);
        let _ = r.next(
            &mut nav,
            REPLAN_MS + 100,
            [0.0, 40.0, 0.0],
            [0.0, 40.0, 1500.0],
        );
        assert_eq!(r.replans, 2);
    }

    /// BOT-111: a kill volume across the whole floor (a strip of water at z 300..400)
    /// keeps every node out of it; without it the grid grows over the strip.
    #[test]
    fn no_node_stands_in_a_kill_volume() {
        let strip =
            ConvexVolume::from_box(V3::new(-6000.0, -50.0, 300.0), V3::new(6000.0, 10.0, 400.0));
        let inside = |n: &Node| n.pos.z > 300.0 - 16.0 && n.pos.z < 400.0 + 16.0;
        let mut nav = NavGrid::new(walled(), [16.0, 40.0, 16.0]).with_kill_volumes(vec![strip]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 30_000, Some([0.0, 40.0, 900.0]));
        assert!(nav.len() > 100, "{} nodes", nav.len());
        assert!(!nav.nodes.values().any(inside));
        // the strip cuts the floor: the way toward the far side ends before it (no straight leg over it)
        let p = nav
            .path([0.0, 40.0, 0.0], [0.0, 40.0, 900.0])
            .unwrap_or_default();
        assert!(p.iter().all(|w| w[2] < 300.0), "{p:?}");
        let mut nav = NavGrid::new(walled(), [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 30_000, Some([0.0, 40.0, 900.0]));
        assert!(nav.nodes.values().any(inside));
    }

    /// BOT-273: two floors with a pit 100 wide between them (z 300..400, its floor 300 down): the way from one floor to
    /// the other is a gap jump over the pit, both ways; over a pit 220 wide (beyond a running jump) no way leads.
    #[test]
    fn a_gap_a_running_jump_clears_is_a_way_both_ways() {
        use crate::testworld::solid_box;
        for (wide, way) in [(100.0f32, true), (220.0, false)] {
            let w = Arc::new(CollisionWorld::from_parts(
                vec![
                    solid_box([-600.0, -64.0, -600.0], [600.0, 0.0, 300.0]),
                    solid_box([-600.0, -364.0, 300.0], [600.0, -300.0, 300.0 + wide]),
                    solid_box([-600.0, -64.0, 300.0 + wide], [600.0, 0.0, 1200.0]),
                ],
                &[],
            ));
            let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]).with_gap_jumps();
            nav.seed([0.0, 40.0, 0.0]);
            while nav.growing() && nav.probes < 2_000_000 {
                nav.expand(2_000, None);
            }
            let far = [0.0f32, 40.0, 800.0];
            for (a, b) in [([0.0f32, 40.0, 0.0], far), (far, [0.0, 40.0, 0.0])] {
                let p = nav.path(a, b).unwrap_or_default();
                let reached = p.last().is_some_and(|e| {
                    flat(V3::new(e[0], e[1], e[2]), V3::new(b[0], b[1], b[2])) < 60.0
                });
                assert_eq!(reached, way, "gap {wide}: {a:?} -> {b:?}: {p:?}");
            }
            assert_eq!(!nav.leaps.is_empty(), way, "gap {wide}");
            // no node stands in the pit (the jump lands on the far floor)
            assert!(nav.nodes.values().all(|n| n.pos.y > 0.0), "gap {wide}");
        }
    }

    /// BOT-282: on a large grid grown a little at a time (its frontier never empty), the gap jumps queued near a
    /// partial way's end are tried at once, and the way then leads over the gap; without that they wait for the whole
    /// grid.
    #[test]
    fn queued_gap_jumps_near_a_partial_way_are_tried_at_once() {
        use crate::testworld::solid_box;
        let w = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-3000.0, -64.0, -3000.0], [3000.0, 0.0, 300.0]),
                solid_box([-3000.0, -364.0, 300.0], [3000.0, -300.0, 400.0]),
                solid_box([-600.0, -64.0, 400.0], [600.0, 0.0, 1200.0]),
            ],
            &[],
        ));
        let (from, far) = ([0.0f32, 40.0, 0.0], [0.0f32, 40.0, 800.0]);
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]).with_gap_jumps();
        nav.seed(from);
        for _ in 0..20 {
            nav.expand_between(2_000, from, far);
        }
        assert!(!nav.frontier.is_empty() && !nav.leap_queue.is_empty() && nav.leaps.is_empty());
        let end = *nav.path(from, far).expect("a partial way").last().unwrap();
        assert!(end[2] < 300.0, "{end:?}");
        assert!(nav.leap_near(&[end, far]) > 0);
        assert!(!nav.leaps.is_empty());
        // (the next partial plans try the jumps queued as the far side grew: its way back over the gap; a side with no
        // way back is a pit the ways keep out of, BOT-119)
        let mut end = end;
        for _ in 0..5 {
            for _ in 0..10 {
                nav.expand_between(2_000, from, far);
            }
            end = *nav.path(from, far).unwrap().last().unwrap();
            nav.leap_near(&[end, far]);
        }
        assert!(
            flat(
                V3::new(end[0], end[1], end[2]),
                V3::new(far[0], far[1], far[2])
            ) < 60.0,
            "{end:?}"
        );
        // a grid without gap jumps queues none
        let mut plain = NavGrid::new(Arc::clone(&nav.world), [16.0, 40.0, 16.0]);
        plain.seed(from);
        plain.expand_between(20_000, from, far);
        assert_eq!(plain.leap_near(&[end, far]), 0);
    }

    /// BOT-278: a pit too wide for a running jump with the rifle but not with the knife in hand is a knife gap jump:
    /// a way over it only for a grid whose body can draw a knife; a pit narrow enough for the rifle stays a rifle jump.
    #[test]
    fn a_gap_only_the_knife_clears_is_a_knife_way() {
        use crate::testworld::solid_box;
        for (wide, rifle, knife) in [
            (100.0f32, true, true),
            (150.0, false, true),
            (220.0, false, false),
        ] {
            let w = Arc::new(CollisionWorld::from_parts(
                vec![
                    solid_box([-600.0, -64.0, -600.0], [600.0, 0.0, 300.0]),
                    solid_box([-600.0, -364.0, 300.0], [600.0, -300.0, 300.0 + wide]),
                    solid_box([-600.0, -64.0, 300.0 + wide], [600.0, 0.0, 1200.0]),
                ],
                &[],
            ));
            let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]).with_gap_jumps();
            nav.seed([0.0, 40.0, 0.0]);
            while nav.growing() && nav.probes < 2_000_000 {
                nav.expand(2_000, None);
            }
            let far = [0.0f32, 40.0, 800.0];
            for on in [false, true] {
                nav.set_knife(on);
                for (a, b) in [([0.0f32, 40.0, 0.0], far), (far, [0.0, 40.0, 0.0])] {
                    let p = nav.path(a, b).unwrap_or_default();
                    let reached = p.last().is_some_and(|e| {
                        flat(V3::new(e[0], e[1], e[2]), V3::new(b[0], b[1], b[2])) < 60.0
                    });
                    let want = rifle || (on && knife);
                    assert_eq!(
                        reached, want,
                        "gap {wide} knife {on}: {a:?} -> {b:?}: {p:?}"
                    );
                    // the leg over the pit is flagged as the knife's when only the knife clears it
                    if reached {
                        let over = p.windows(2).any(|l| nav.knife_link(l[0], l[1]));
                        assert_eq!(over, !rifle, "gap {wide}: {p:?}");
                    }
                }
            }
            assert_eq!(nav.has_knife_leaps(), knife && !rifle, "gap {wide}");
        }
    }

    /// BOT-273: a grid built without asking for gap jumps (the server's co-op AI: its walker does not jump) has none.
    #[test]
    fn a_grid_has_gap_jumps_only_when_asked() {
        use crate::testworld::solid_box;
        let w = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-600.0, -64.0, -600.0], [600.0, 0.0, 300.0]),
                solid_box([-600.0, -364.0, 300.0], [600.0, -300.0, 400.0]),
                solid_box([-600.0, -64.0, 400.0], [600.0, 0.0, 1200.0]),
            ],
            &[],
        ));
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]);
        assert!(!nav.gap_jumps);
        nav.seed([0.0, 40.0, 0.0]);
        while nav.growing() && nav.probes < 2_000_000 {
            nav.expand(2_000, None);
        }
        assert!(nav.leaps.is_empty());
        let p = nav
            .path([0.0, 40.0, 0.0], [0.0, 40.0, 800.0])
            .unwrap_or_default();
        assert!(p.iter().all(|w| w[2] < 300.0), "{p:?}");
    }

    /// BOT-111: two floors with a gap between them (z 300..500) and a bridge at x 800..1000: the way from one floor
    /// to the other takes the bridge; no straight leg crosses the gap (the gap has no walls to stop the sweep).
    #[test]
    fn a_straight_leg_never_crosses_a_gap() {
        use crate::testworld::solid_box;
        let w = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 300.0]),
                solid_box([-2000.0, -64.0, 500.0], [2000.0, 0.0, 2000.0]),
                solid_box([800.0, -64.0, 300.0], [1000.0, 0.0, 500.0]),
            ],
            &[],
        ));
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 60_000, Some([0.0, 40.0, 900.0]));
        let p = nav
            .path([0.0, 40.0, 0.0], [0.0, 40.0, 900.0])
            .expect("a path");
        let mut from = [0.0f32, 40.0, 0.0];
        for q in &p {
            // a leg that crosses z 300..500 does it on the bridge (the body's centre within a radius of it once it
            // is off the floors' edges)
            if (from[2] < 300.0) != (q[2] < 300.0) || (from[2] > 500.0) != (q[2] > 500.0) {
                let t = |z: f32| (z - from[2]) / (q[2] - from[2]);
                for z in [320.0, 400.0, 480.0] {
                    let k = t(z);
                    if (0.0..=1.0).contains(&k) {
                        let x = from[0] + (q[0] - from[0]) * k;
                        assert!(
                            (784.0..=1016.0).contains(&x),
                            "leg {from:?} -> {q:?} over the gap: {p:?}"
                        );
                    }
                }
            }
            from = *q;
        }
    }

    /// BOT-111: the greedy way-finder's danger test: on the floor is safe; above water (a kill volume under a
    /// non-solid surface), over the void and over a high drop is not.
    #[test]
    fn danger_is_a_kill_volume_below_the_void_or_a_high_drop() {
        use crate::testworld::solid_box;
        let w = CollisionWorld::from_parts(
            vec![
                solid_box([-1000.0, -64.0, -1000.0], [0.0, 0.0, 1000.0]),
                solid_box([0.0, -1064.0, -1000.0], [1000.0, -1000.0, 0.0]),
                solid_box([0.0, -864.0, 0.0], [1000.0, -800.0, 1000.0]),
            ],
            &[],
        );
        let water = vec![ConvexVolume::from_box(
            V3::new(0.0, -800.0, 0.0),
            V3::new(1000.0, -500.0, 1000.0),
        )];
        let d = [16.0, 40.0, 16.0];
        assert!(!in_danger(&w, &water, d, [-500.0, 40.0, 0.0]), "the floor");
        assert!(
            in_danger(&w, &water, d, [500.0, 40.0, 500.0]),
            "over the water"
        );
        assert!(
            in_danger(&w, &water, d, [500.0, 40.0, -500.0]),
            "a 1000-unit drop"
        );
        assert!(in_danger(&w, &water, d, [2000.0, 40.0, 0.0]), "the void");
    }

    /// BOT-112: stairs of 16-unit risers on 16-unit treads (48 up per lattice step, more than STEP_UP) up to a
    /// platform 96 high: the grid climbs them and comes back down (the lattice step alone found no place on them).
    #[test]
    fn a_stairway_steeper_than_the_lattice_step_is_climbed() {
        use crate::testworld::solid_box;
        let mut models = vec![solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0])];
        for k in 0..6 {
            let z = 200.0 + 16.0 * k as f32;
            models.push(solid_box(
                [-200.0, 0.0, z],
                [200.0, 16.0 * (k + 1) as f32, 700.0],
            ));
        }
        let w = Arc::new(CollisionWorld::from_parts(models, &[]));
        let top = [0.0f32, 136.0, 500.0];
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 40_000, Some(top));
        let up = nav.path([0.0, 40.0, 0.0], top).expect("a way up");
        let end = up[up.len() - 1];
        assert!(
            end[1] > 120.0
                && flat(
                    V3::new(end[0], end[1], end[2]),
                    V3::new(top[0], top[1], top[2])
                ) <= STEP * 1.5,
            "{up:?}"
        );
        let down = nav.path(end, [0.0, 40.0, 0.0]).expect("a way down");
        assert!(down[down.len() - 1][1] < 50.0, "{down:?}");
        // a ledge as high as the stairs (a box with no steps) is no way up
        let ledge = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0]),
                solid_box([-200.0, 0.0, 200.0], [200.0, 96.0, 700.0]),
            ],
            &[],
        ));
        let mut nav = NavGrid::new(ledge, [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 40_000, Some(top));
        assert!(
            nav.nodes.values().all(|n| n.pos.y < 60.0),
            "no node on the ledge"
        );
    }

    /// FT-S11: `route` toward a goal the grid does not reach yet ends at the reachable node nearest to it (a step
    /// nearer than the start), where `path` gives none; a pen whose every node is grown is a closed way, and the grid
    /// seeded and grown where the body stands has its links at once.
    #[test]
    fn a_route_ends_nearest_to_a_goal_it_does_not_reach_and_a_pen_is_closed() {
        use crate::testworld::solid_box;
        let w = walled();
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]).without_pits();
        assert!(nav.seed_grown([0.0, 40.0, 0.0]));
        assert!(!nav.seed_grown([0.0, 40.0, 0.0]), "known already");
        assert_eq!(nav.links_near([0.0, 40.0, 0.0], 1.0)[0].1.len(), 8);
        nav.expand(400, None); // BOT-131: a link costs one probe more (the floor halfway)
                               // a place behind the wall, known but not linked yet: the node nearest to the goal is out of reach
        let goal = [0.0f32, 40.0, 1200.0];
        assert!(nav.seed(goal));
        assert!(nav.path([0.0, 40.0, 0.0], goal).is_none());
        let r = nav.route([0.0, 40.0, 0.0], goal).expect("a way nearer");
        let end = r[r.len() - 1];
        assert!(end[2] > STEP * 2.0, "{end:?}");
        assert!(!nav.last_way_closed(), "the grid still grows");
        // a closed room: a floor and four walls around the start
        let pen = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0]),
                solid_box([-200.0, 0.0, -200.0], [-160.0, 300.0, 200.0]),
                solid_box([160.0, 0.0, -200.0], [200.0, 300.0, 200.0]),
                solid_box([-200.0, 0.0, -200.0], [200.0, 300.0, -160.0]),
                solid_box([-200.0, 0.0, 160.0], [200.0, 300.0, 200.0]),
            ],
            &[],
        ));
        let mut nav = NavGrid::new(pen, [16.0, 40.0, 16.0]).without_pits();
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 100_000, None);
        assert!(!nav.growing());
        let _ = nav.route([0.0, 40.0, 0.0], [0.0, 40.0, 1200.0]);
        assert!(nav.last_way_closed(), "no way out of the pen");
    }

    /// FT-S11: `walk` stops at a wall (never into it), `free_place` takes a body out of a box it stands in, and
    /// `shortcut` skips to the farthest node the body walks to straight.
    #[test]
    fn walk_stops_at_walls_and_a_body_in_a_box_is_set_free() {
        let w = walled();
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]);
        let mut p = [0.0f32, 40.0, 500.0];
        for _ in 0..40 {
            match nav.walk(p, [0.0, 40.0, 1200.0], 10.0, STEP_UP) {
                Some(q) => {
                    assert!(nav.fits(q));
                    p = q;
                }
                None => break,
            }
        }
        assert!(
            p[2] < 580.0 - 16.0 + 0.5 && p[2] > 540.0,
            "stopped at the wall: {p:?}"
        );
        // half in the wall: a standing place beside it
        let inside = [0.0f32, 40.0, 590.0];
        assert!(!nav.fits(inside));
        let out = nav.free_place(inside, 96.0).expect("a place");
        assert!(
            nav.fits(out) && (out[2] <= 564.0 || out[2] >= 636.0),
            "{out:?}"
        );
        // a straight row of nodes on open floor: the farthest is taken
        let row: Vec<[f32; 3]> = (1..6).map(|k| [48.0 * k as f32, 40.0, 0.0]).collect();
        assert_eq!(nav.shortcut([0.0, 40.0, 0.0], &row, 6), 4);
    }

    /// FT-S11: a body moved by `walk` in short strides goes up and down a stairway (treads of 16, risers of 8 and of
    /// 16) and over flat floor, and never stands inside the world.
    #[test]
    fn a_body_walks_up_and_down_stairs_in_short_strides() {
        use crate::testworld::solid_box;
        for riser in [8.0f32, 16.0] {
            let mut models = vec![solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0])];
            for k in 0..6 {
                let z = 200.0 + 16.0 * k as f32;
                models.push(solid_box(
                    [-200.0, 0.0, z],
                    [200.0, riser * (k + 1) as f32, 900.0],
                ));
            }
            let w = Arc::new(CollisionWorld::from_parts(models, &[]));
            let mut nav = NavGrid::new(w, [24.0, 53.0, 24.0]);
            let mut p = [0.0f32, 54.0, 0.0];
            let top = [0.0f32, 300.0, 700.0];
            for _ in 0..200 {
                if let Some(q) = nav.walk(p, top, 10.0, STEP_UP) {
                    assert!(nav.fits(q));
                    p = q;
                }
            }
            assert!(
                p[2] > 650.0 && p[1] > riser * 6.0 + 50.0,
                "riser {riser}: up to {p:?}"
            );
            for _ in 0..200 {
                if let Some(q) = nav.walk(p, [0.0, 54.0, -300.0], 10.0, STEP_UP) {
                    assert!(nav.fits(q));
                    p = q;
                }
            }
            assert!(p[2] < -250.0 && p[1] < 60.0, "riser {riser}: down to {p:?}");
        }
    }

    /// BOT-112: a node dropped from a ledge is no way back up: the link from the top to the floor is one-way.
    #[test]
    fn a_drop_is_walked_down_only() {
        use crate::testworld::solid_box;
        let w = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0]),
                solid_box([-2000.0, 0.0, -2000.0], [2000.0, 80.0, 300.0]),
            ],
            &[],
        ));
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]);
        nav.seed([0.0, 120.0, 0.0]);
        grow(&mut nav, 40_000, Some([0.0, 40.0, 900.0]));
        assert!(
            nav.path([0.0, 120.0, 0.0], [0.0, 40.0, 900.0]).is_some(),
            "down the ledge"
        );
        let back = nav.path([0.0, 40.0, 900.0], [0.0, 120.0, 0.0]);
        assert!(
            back.as_ref().is_none_or(|p| p.iter().all(|w| w[1] < 60.0)),
            "no way back up: {back:?}"
        );
    }

    /// BOT-131: a gap between two floors a little wider than the body (over the void, Two Towers' cracks over the
    /// water) is no way: no node stands with its centre over it and no link crosses it.
    #[test]
    fn no_way_crosses_a_gap_wider_than_the_body() {
        let w = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-2000.0, -64.0, -2000.0], [-20.0, 0.0, 2000.0]),
                solid_box([20.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0]),
            ],
            &[],
        ));
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]);
        assert!(nav.seed([-200.0, 40.0, 0.0]));
        grow(&mut nav, 60_000, Some([200.0, 40.0, 0.0]));
        assert!(
            nav.links_near([0.0, 40.0, 0.0], 2000.0)
                .iter()
                .all(|(n, _)| n[0] < -20.0),
            "a node over the gap or beyond it"
        );
        assert!(!reaches_to(
            &mut nav,
            [-200.0, 40.0, 0.0],
            [200.0, 40.0, 0.0]
        ));
    }

    /// Whether the grid's path from `a` ends within 72 units (flat) of `b`.
    fn reaches_to(nav: &mut NavGrid, a: [f32; 3], b: [f32; 3]) -> bool {
        nav.path(a, b)
            .is_some_and(|p| flat(V3::from_array(p[p.len() - 1]), V3::from_array(b)) < 72.0)
    }

    /// BOT-132: a bar higher than a step and lower than a jump is a way (a jump up onto it, a drop off it); a wall
    /// higher than a jump is none. BOT-141: a crate 70 high is jumped onto (the body gets onto 80, MEASURED), one 90
    /// high is not.
    #[test]
    fn a_bar_lower_than_a_jump_is_jumped_onto() {
        let world = |h: f32| {
            Arc::new(CollisionWorld::from_parts(
                vec![
                    solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0]),
                    solid_box([-2000.0, 0.0, 100.0], [2000.0, h, 160.0]),
                ],
                &[],
            ))
        };
        let mut nav = NavGrid::new(world(45.0), [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 80_000, Some([0.0, 40.0, 400.0]));
        assert!(
            reaches_to(&mut nav, [0.0, 40.0, 0.0], [0.0, 40.0, 400.0]),
            "over the bar"
        );
        assert!(
            reaches_to(&mut nav, [0.0, 40.0, 400.0], [0.0, 40.0, 0.0]),
            "and back over it"
        );
        let mut nav = NavGrid::new(world(70.0), [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 80_000, Some([0.0, 40.0, 400.0]));
        assert!(
            reaches_to(&mut nav, [0.0, 40.0, 0.0], [0.0, 40.0, 400.0]),
            "over a crate 70 high"
        );
        let mut nav = NavGrid::new(world(90.0), [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 80_000, Some([0.0, 40.0, 400.0]));
        assert!(!reaches_to(&mut nav, [0.0, 40.0, 0.0], [0.0, 40.0, 400.0]));
    }

    /// BOT-186: the take-off of a jump link onto the bar's top is a node on the floor before the bar, within the jump
    /// link's two lattice steps; a node no jump link leads onto has none.
    #[test]
    fn a_jump_links_take_off_is_its_lower_node() {
        let w = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0]),
                solid_box([-2000.0, 0.0, 100.0], [2000.0, 45.0, 160.0]),
            ],
            &[],
        ));
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 80_000, Some([0.0, 40.0, 400.0]));
        let way = nav
            .path([0.0, 40.0, 0.0], [0.0, 40.0, 400.0])
            .expect("a way");
        let top = *way.iter().find(|p| p[1] > 80.0).expect("over the bar");
        assert!(nav.jumped_onto(top));
        let t = nav.jump_takeoff(top, [0.0, 40.0, 0.0]).expect("a take-off");
        assert!((t[1] - 40.0).abs() < 1.0 && t[2] < 100.0, "{t:?}");
        assert!(
            (top[0] - t[0]).hypot(top[2] - t[2]) <= STEP * 2.0 + 1.0,
            "{t:?} {top:?}"
        );
        assert_eq!(nav.jump_takeoff([0.0, 40.0, 0.0], [0.0, 40.0, 0.0]), None);
    }

    /// BOT-132: a ladder up a wall is a way both ways once the grid has it; without it the upper floor is out of
    /// reach.
    #[test]
    fn a_ladder_is_a_way_up_and_down() {
        let w = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0]),
                solid_box([-2000.0, 0.0, 200.0], [2000.0, 200.0, 2000.0]),
            ],
            &[],
        ));
        let ladder =
            ConvexVolume::from_box(V3::new(-30.0, 0.0, 190.0), V3::new(30.0, 200.0, 200.0));
        let (low, high) = ([0.0f32, 40.0, 0.0], [0.0f32, 240.0, 600.0]);
        let mut plain = NavGrid::new(w.clone(), [16.0, 40.0, 16.0]);
        plain.seed(low);
        grow(&mut plain, 60_000, Some(high));
        assert!(!reaches_to(&mut plain, low, high));
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]).with_ladders(&[ladder]);
        nav.seed(low);
        grow(&mut nav, 60_000, Some(high));
        assert!(reaches_to(&mut nav, low, high), "up the ladder");
        assert!(reaches_to(&mut nav, high, low), "and down it");
    }

    /// BOT-197: a ladder whose foot's lattice key is held by a place more than a step off, with no node beside the key
    /// to stand in (a grid grown elsewhere first, along a bot's walks), still joins the grid: the foot takes a node at
    /// its own place under a key of its own, and the ladder is a way up and down. Before, the ladder was marked joined
    /// with no climb link, for good.
    #[test]
    fn a_ladder_end_whose_key_another_place_holds_still_joins() {
        let w = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0]),
                solid_box([-2000.0, 0.0, 200.0], [2000.0, 200.0, 2000.0]),
            ],
            &[],
        ));
        let ladder = ConvexVolume::from_box(V3::new(-7.0, 0.0, 190.0), V3::new(53.0, 200.0, 200.0));
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]).with_ladders(&[ladder]);
        let (foot, _, _) = nav.ladders[0];
        let k = key_of(foot);
        // a place of the foot's key more than a step off it (the ladder stands so that its foot lies near a corner of
        // its key's 48 by 48 square)
        let held = (-1..=1)
            .flat_map(|i| (-1..=1).map(move |j| (i, j)))
            .map(|(i, j)| {
                V3::new(
                    (k.0 as f32 + 0.49 * i as f32) * STEP,
                    foot.y,
                    (k.2 as f32 + 0.49 * j as f32) * STEP,
                )
            })
            .find(|q| key_of(*q) == k && dist(*q, foot) > STEP)
            .expect("a place of the key a step off the foot");
        let at = nav.stand(held).expect("the body stands there");
        assert_eq!(key_of(at), k);
        nav.nodes.insert(
            k,
            Node {
                pos: at,
                links: Vec::new(),
                expanded: false,
            },
        );
        nav.frontier.push_back(k);
        let mut added = 0;
        let end = nav.ladder_end(0, 0, foot, &mut added);
        assert_eq!(end, ladder_key(0, 0), "the foot under a key of its own");
        assert_eq!((added, nav.nodes[&end].pos), (1, foot));
        nav.nodes.remove(&end);
        nav.frontier.retain(|f| *f != end);
        let (low, high) = ([at.x, 40.0, at.z - 100.0], [0.0f32, 240.0, 600.0]);
        nav.seed(low);
        grow(&mut nav, 60_000, Some(high));
        assert!(nav.ladders[0].2.is_some(), "the ladder joined");
        assert!(reaches_to(&mut nav, low, high), "up the ladder");
        assert!(reaches_to(&mut nav, high, low), "and down it");
    }

    /// BOT-176: a ladder up a wall through a hatch that opens 40 beyond the wall: the place a body's width out from
    /// the ladder hangs over the shaft (its centre has no floor under it), the place half a step farther out is the
    /// ladder's top. Before, the ladder had no top and the floor above was out of reach (Snow Valley's hatch ladder
    /// at (-1478, 623..1119, 468)).
    #[test]
    fn a_ladder_up_through_a_wide_hatch_is_a_way() {
        let w = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0]),
                solid_box([-2000.0, 0.0, -200.0], [2000.0, 800.0, -10.0]),
                solid_box([-2000.0, 400.0, 40.0], [2000.0, 416.0, 2000.0]),
                solid_box([80.0, 400.0, -10.0], [2000.0, 416.0, 40.0]),
                solid_box([-2000.0, 400.0, -10.0], [-80.0, 416.0, 40.0]),
            ],
            &[],
        ));
        let ladder = ConvexVolume::from_box(V3::new(-30.0, 0.0, -10.0), V3::new(30.0, 430.0, 2.0));
        let (low, high) = ([0.0f32, 40.0, 300.0], [0.0f32, 456.0, 300.0]);
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]).with_ladders(&[ladder]);
        assert_eq!(nav.ladders.len(), 1, "the ladder has a foot and a top");
        nav.seed(low);
        grow(&mut nav, 200_000, Some(high));
        assert!(reaches_to(&mut nav, low, high), "up through the hatch");
    }

    /// BOT-131: a body pressed into a wall (its cylinder overlaps the wall's face a little) still joins the grid.
    #[test]
    fn a_body_flush_with_a_wall_joins_the_grid() {
        let w = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-2000.0, -64.0, -2000.0], [2000.0, 0.0, 2000.0]),
                solid_box([20.0, 0.0, -2000.0], [2000.0, 300.0, 2000.0]),
            ],
            &[],
        ));
        let mut nav = NavGrid::new(w, [16.0, 40.0, 16.0]);
        assert!(!nav.fits([5.0, 40.0, 0.0]));
        assert!(nav.seed([5.0, 40.0, 0.0]));
    }

    /// BOT-112 / BOT-113: a goal just behind a wall the grid has not grown around yet: the plan ends on the near
    /// side, and once the bot stands there the greedy way-finder takes over for a while instead of the bot standing
    /// at the wall; grown around, the plan's end sees the goal.
    #[test]
    fn a_plan_that_ends_behind_a_wall_from_the_goal_hands_over_to_the_greedy_finder() {
        let goal = [0.0f32, 40.0, 700.0];
        let mut nav = NavGrid::new(walled(), [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 3_000, None);
        let p = nav.path([0.0, 40.0, 0.0], goal).expect("toward the wall");
        let end = p[p.len() - 1];
        assert!(end[2] < 580.0, "{p:?}");
        let mut r = Route::default();
        assert_eq!(
            r.next(&mut nav, 0, end, goal),
            None,
            "at the plan's end: greedy"
        );
        assert_eq!(
            r.next(&mut nav, EDGE_GREEDY_MS / 2, end, goal),
            None,
            "still greedy"
        );
        // a step away from the end (the greedy finder walks): still no plan until the time is up
        let aside = [end[0] + 40.0, end[1], end[2] - 40.0];
        assert_eq!(
            r.next(&mut nav, EDGE_GREEDY_MS / 2 + 100, aside, goal),
            None,
            "the hold"
        );
        grow(&mut nav, 60_000, Some(goal));
        let p = nav.path([0.0, 40.0, 0.0], goal).expect("around the wall");
        let end = p[p.len() - 1];
        assert!(end[2] > 620.0, "{p:?}");
    }

    /// BOT-113: a bot that makes no way along its plan gives up the step toward its first waypoint and plans again.
    #[test]
    fn a_route_without_progress_gives_up_its_step() {
        let mut nav = NavGrid::new(walled(), [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 30_000, Some([0.0, 40.0, 900.0]));
        let mut r = Route::default();
        let at = [0.0f32, 40.0, 0.0];
        let goal = [0.0f32, 40.0, 900.0];
        let mut t = 0;
        while t <= ROUTE_STUCK_MS + 2 * REPLAN_MS {
            r.next(&mut nav, t, at, goal);
            t += 100;
        }
        assert!(r.stuck >= 1, "the body stood still: {} given up", r.stuck);
        let links = nav.nodes[&nav.nearest(V3::new(0.0, 40.0, 0.0), 30.0).unwrap()]
            .links
            .len();
        assert!(links < 8, "{links} links left");
    }

    /// BOT-117: a roaming goal is a known node at least the asked distance away, the same one for the same pick.
    #[test]
    fn a_far_node_is_far_and_follows_the_pick() {
        let mut nav = NavGrid::new(walled(), [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        grow(&mut nav, 20_000, None);
        let at = [0.0f32, 40.0, 0.0];
        let a = nav.far_node(at, 800.0, 7).expect("a far node");
        assert!(
            flat(V3::new(a[0], a[1], a[2]), V3::new(0.0, 40.0, 0.0)) >= 800.0,
            "{a:?}"
        );
        assert_eq!(nav.far_node(at, 800.0, 7), Some(a));
        assert!((0..20)
            .filter_map(|k| nav.far_node(at, 800.0, k))
            .any(|b| b != a));
        assert_eq!(nav.far_node(at, 1.0e6, 7), None);
    }

    /// BOT-143: with no node far enough the farthest known one is the fallback; a point in the air snaps to the
    /// standing node under it.
    #[test]
    fn the_farthest_node_and_a_safe_node_for_a_point_in_the_air() {
        let mut nav = NavGrid::new(walled(), [16.0, 40.0, 16.0]);
        let at = [0.0f32, 40.0, 0.0];
        assert_eq!(nav.farthest_node(at), None);
        nav.seed(at);
        grow(&mut nav, 300, None);
        let f = nav.farthest_node(at).expect("a node");
        let d = flat(V3::new(f[0], f[1], f[2]), V3::from_array(at));
        assert!(
            nav.links_near(at, 1.0e6)
                .iter()
                .all(|(p, _)| flat(V3::from_array(*p), V3::from_array(at)) <= d + 1e-3),
            "{f:?}"
        );
        let up = [100.0f32, 400.0, 100.0];
        let g = nav.safe_node(up, 200.0).expect("a node under the point");
        assert!((g[1] - 40.0).abs() < 2.0, "{g:?}");
        assert!(flat(V3::from_array(g), V3::from_array(up)) <= 48.0, "{g:?}");
        assert_eq!(nav.safe_node([1.0e5, 40.0, 0.0], 200.0), None);
    }

    /// BOT-145: the node a bot that gives its goal up walks to is one its links lead to: in a pen, a node of the pen
    /// (the farthest when none is far enough), never one beyond the walls.
    #[test]
    fn a_reachable_far_node_is_one_the_links_lead_to() {
        let pen = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-3000.0, -64.0, -3000.0], [3000.0, 0.0, 3000.0]),
                solid_box([-200.0, 0.0, -200.0], [200.0, 300.0, -180.0]),
                solid_box([-200.0, 0.0, 180.0], [200.0, 300.0, 200.0]),
                solid_box([-200.0, 0.0, -200.0], [-180.0, 300.0, 200.0]),
                solid_box([180.0, 0.0, -200.0], [200.0, 300.0, 200.0]),
            ],
            &[],
        ));
        let mut nav = NavGrid::new(pen, [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        // and a part of the grid outside the pen that no link joins
        nav.seed([1000.0, 40.0, 0.0]);
        while nav.growing() && nav.probes < 400_000 {
            nav.expand(500, None);
        }
        for pick in 0..8 {
            let g = nav
                .reachable_far([0.0, 40.0, 0.0], 600.0, pick)
                .expect("a node of the pen");
            assert!(g[0].abs() < 180.0 && g[2].abs() < 180.0, "{g:?}");
        }
        let out = nav
            .reachable_far([1000.0, 40.0, 0.0], 600.0, 3)
            .expect("a far node outside");
        assert!(
            ((out[0] - 1000.0).powi(2) + out[2].powi(2)).sqrt() >= 600.0,
            "{out:?}"
        );
    }

    /// BOT-159: a pen is a confined part of the grid once grown (its nodes), the open floor outside it is none, and a
    /// part not grown yet is none either.
    #[test]
    fn a_pen_is_a_confined_part_and_the_open_floor_is_not() {
        let pen = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-3000.0, -64.0, -3000.0], [3000.0, 0.0, 3000.0]),
                solid_box([-200.0, 0.0, -200.0], [200.0, 300.0, -180.0]),
                solid_box([-200.0, 0.0, 180.0], [200.0, 300.0, 200.0]),
                solid_box([-200.0, 0.0, -200.0], [-180.0, 300.0, 200.0]),
                solid_box([180.0, 0.0, -200.0], [200.0, 300.0, 200.0]),
            ],
            &[],
        ));
        let mut nav = NavGrid::new(pen, [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        nav.seed([1000.0, 40.0, 0.0]);
        assert_eq!(nav.confined_part([0.0, 40.0, 0.0], 600.0), None);
        while nav.growing() && nav.probes < 400_000 {
            nav.expand(500, None);
        }
        let part = nav.confined_part([0.0, 40.0, 0.0], 600.0).expect("the pen");
        assert!(part.len() > 4, "{part:?}");
        assert!(part
            .iter()
            .all(|p| p[0].abs() < 180.0 && p[2].abs() < 180.0));
        assert_eq!(nav.confined_part([1000.0, 40.0, 0.0], 600.0), None);
    }

    /// BOT-189: a pen is a dead end, the open floor beside it is not, and nor is a place no body stands at; the
    /// verdict is kept for the place.
    #[test]
    fn a_pen_is_a_dead_end_and_the_open_floor_is_not() {
        let pen = Arc::new(CollisionWorld::from_parts(
            vec![
                solid_box([-3000.0, -64.0, -3000.0], [3000.0, 0.0, 3000.0]),
                solid_box([-100.0, 0.0, -100.0], [100.0, 300.0, -80.0]),
                solid_box([-100.0, 0.0, 80.0], [100.0, 300.0, 100.0]),
                solid_box([-100.0, 0.0, -100.0], [-80.0, 300.0, 100.0]),
                solid_box([80.0, 0.0, -100.0], [100.0, 300.0, 100.0]),
            ],
            &[],
        ));
        let nav = NavGrid::new(pen, [16.0, 40.0, 16.0]);
        assert!(nav.dead_end([0.0, 40.0, 0.0], DEAD_END_PROBES, 600.0));
        assert!(
            nav.dead_end([0.0, 40.0, 0.0], DEAD_END_PROBES, 600.0),
            "kept"
        );
        assert!(!nav.dead_end([1000.0, 40.0, 0.0], DEAD_END_PROBES, 600.0));
        assert!(
            !nav.dead_end([1000.0, -500.0, 0.0], DEAD_END_PROBES, 600.0),
            "no body stands there"
        );
        assert!(nav.is_empty(), "the grid itself is not grown");
    }

    #[test]
    fn off_the_grid_there_is_no_route() {
        let mut nav = NavGrid::new(walled(), [16.0, 40.0, 16.0]);
        nav.seed([0.0, 40.0, 0.0]);
        nav.expand(BUDGET, None);
        let mut r = Route::default();
        assert_eq!(
            r.next(&mut nav, 0, [3000.0, 40.0, 3000.0], [0.0, 40.0, 0.0]),
            None
        );
    }
}
