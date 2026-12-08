//! The bot's body: a `dc-sim` player that stands at its spawn or walks a small circle, stepped at a fixed rate,
//! and turned into the fields of the player update 0x64 (body angles, control word, movement trailer).
//!
//! Collision: the ROM world's collision geometry when the world was loaded from the user's ROM, else a flat floor
//! under the spawn point (BOT-2, proposed).
// SPEC: MOVEMENT_2009.md §12.2 (what the client sends), §12.4 (teleport 0x0020: move_seq, position, box)

use dc_sim::{
    bits, CollModel, Collider, CollisionWorld, Commands, Container, ContainerVolumes, ConvexPoly,
    FixedStep, GaugeMode, MovementParams, PlayerState, SpeedMods, TickInput, SURF_SOLID, V3,
};

use std::sync::Arc;

use crate::shell::{MoveReport, MoveTrailer};

/// Standing half extents used until the server sends a box (0xa0 flag 0x0020). Made up for the bot, not a ROM
/// value (the 2009 client reads its own from the player model, MOVEMENT_2009.md §9.2).
// DC-DEFAULT: BOT-1 (proposed) bot standing box 16 x 40 x 16 half extents until the server's teleport box
pub const BOT_STAND_DIMS: [f32; 3] = [16.0, 40.0, 16.0];
/// One full turn of the walking circle takes this long (with the walk speed this gives the circle's size).
// DC-DEFAULT: BOT-4 (proposed) walking circle: forward held, yaw turning one full turn per 8 s
pub const CIRCLE_TURN_SECONDS: f32 = 8.0;
/// How far below the spawn point a floor is searched in the loaded world before the flat floor is used.
// DC-DEFAULT: BOT-2 (proposed) flat floor when the loaded world has no floor within 2000 units below the spawn
pub const FLOOR_SEARCH: f32 = 2000.0;
/// View pitch (radians) a walking bot holds on a ladder: up (negative) towards a goal above, down towards one
/// below. On a ladder the acceleration follows the full view direction, so the pitch is what climbs.
// SPEC: MOVEMENT_2009.md §11.4 (look up to climb), §6.4 (on a ladder Fdir = F unnormalised)
// DC-DEFAULT: BOT-61 (proposed) the bot climbs a ladder it walks onto: pitch 1.2 rad towards its goal's height
pub const LADDER_PITCH: f32 = 1.2;
/// A goal less than this far above or below the body centre counts as level: the bot climbs up (a ladder leads
/// somewhere; the top is a floor it can walk on).
// DC-DEFAULT: BOT-61 (proposed)
pub const LADDER_LEVEL_BAND: f32 = 40.0;
/// "Standing on nothing" value of the trailer's standing ids (-1 / -1).
// SPEC: MOVEMENT_2009.md §12.2 ([standing:u64] the standing ids or -1 / -1)
pub const STANDING_NONE: u64 = u64::MAX;
/// Trailer `surface` of a body on a ladder (0 otherwise: the bot names no ground material). The game server restarts
/// a fall at every ladder trailer, so a body that climbs down a long ladder lands with no fall behind it.
// SPEC: MOVEMENT_2009.md §10.2 (on a ladder the surface type is forced to 200), §12.2 (`surface` 200 on the ladder)
// DC-DEFAULT: BOT-181 (proposed)
pub const LADDER_SURFACE: u8 = 200;

/// BOT-149: the equipment slots and item number bases of the worn gear whose speed rows count (head gear `Hair<n>`,
/// goggles `Goggle<n>`, backpack `Backpack<n>`; the row is the item number less the base), as the client reads its
/// own (CLI-1137); no head item = head-gear row 0 (the client's start look).
// SPEC: PROTOCOL_2009.md §3.3 (0x323 +0x12 item number per equipment slot), §4.5 (item number ranges 4000 / 5000 /
// 7000)
pub const SLOT_HEAD: usize = 4;
pub const SLOT_GOGGLE: usize = 6;
pub const SLOT_BACKPACK: usize = 9;
const GEAR_BASES: [(usize, i32); 3] = [
    (SLOT_HEAD, 4000),
    (SLOT_GOGGLE, 5000),
    (SLOT_BACKPACK, 7000),
];

/// BOT-149: the head-gear, backpack and goggle rows of an equipment list (0x323 item numbers per slot, -1 empty).
pub fn gear_rows(equipped: &[i32]) -> (Option<u32>, Option<u32>, Option<u32>) {
    let row = |slot: usize| -> Option<u32> {
        let base = GEAR_BASES.iter().find(|(s, _)| *s == slot)?.1;
        let n = *equipped.get(slot)?;
        (n >= base && n < base + 1000).then(|| (n - base) as u32)
    };
    (
        Some(row(SLOT_HEAD).unwrap_or(0)),
        row(SLOT_BACKPACK),
        row(SLOT_GOGGLE),
    )
}

/// BOT-149: the speed modifiers of a bot's own loadout from the ROM rows, as the client's mover takes them
/// (MOVEMENT_2009.md §7, `dc_sim::SpeedTable::mods`): the weapon in hand (`weapon`: the last held, CLI-341; a pistol
/// or a knife has its own lower `MovePenalty`), body row 0 (the default character, DSV-24 / CLI-340), the worn gear
/// (`gear` = [`gear_rows`], CLI-1137) and the Quarantine override row (DSV-320, BOT-143); `slowed`: an infected body's
/// hit slow runs (BOT-143 / CLI-1760). Every stance and the sprint scale by `1 - penalty`.
// DC-DEFAULT: BOT-149 (proposed) body row 0 (the bots' lobby lines name no character)
pub fn loadout_mods(
    rows: &dc_sim::SpeedTable,
    weapon: Option<u16>,
    gear: (Option<u32>, Option<u32>, Option<u32>),
    override_row: Option<u32>,
    slowed: bool,
) -> SpeedMods {
    loadout_mods_body(rows, Some(0), weapon, gear, override_row, slowed)
}

/// BOT-174: [`loadout_mods`] with the body row of the bot's own look (`body`; see [`own_body_row`]): the vest the
/// server dresses it with (a light vest's body row has a lower `MovePenalty`) counts as it does for a player.
pub fn loadout_mods_body(
    rows: &dc_sim::SpeedTable,
    body: Option<u32>,
    weapon: Option<u16>,
    gear: (Option<u32>, Option<u32>, Option<u32>),
    override_row: Option<u32>,
    slowed: bool,
) -> SpeedMods {
    let mut m = rows.mods(&dc_sim::Loadout {
        weapon,
        body,
        body_override: override_row,
        head: gear.0,
        backpack: gear.1,
        goggles: gear.2,
        ..dc_sim::Loadout::default()
    });
    if slowed {
        m.penalty = 1.0 - (1.0 - m.penalty.clamp(-1.0, 1.0)) * crate::qrt::SHOT_SLOW_FACTOR;
    }
    m
}

/// BOT-174: the body row of the bot's own look: the `[Model<n>]` row whose model file is the first named model entry
/// of its character object (`models`: the object's model file ids in block order, `name`: a file id's name), as the
/// client takes its own (CLI-340); `None` while the look names none the table knows. The server picks that body from
/// the equipment (the character item, else the vest, DSV-271 / DSV-474), so the bot moves with the vest it was given
/// and never faster than its look allows.
// DC-DEFAULT: BOT-174 (proposed)
pub fn own_body_row<'a>(
    rows: &dc_sim::SpeedTable,
    models: impl IntoIterator<Item = u16>,
    name: impl Fn(u16) -> Option<&'a str>,
) -> Option<u32> {
    let file = models
        .into_iter()
        .filter(|id| *id != 0xFFFF)
        .find_map(&name)?;
    rows.body_row_of_file(file)
}

/// What the body does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MotionKind {
    Stand,
    /// Walk forward while turning at a constant rate.
    Circle,
    /// Stand, or walk in the direction [`Body::steer`] gives (the shooter's way-finder, `crate::hunt`).
    Hunt,
}

/// The bot's simulated body.
#[derive(Clone)]
pub struct Body {
    params: MovementParams,
    state: PlayerState,
    clock: FixedStep,
    /// Pitch, yaw, roll (radians).
    pub angles: [f32; 3],
    kind: MotionKind,
    world: Arc<CollisionWorld>,
    /// The ROM world is used (false: flat floor).
    pub rom_world: bool,
    pub ticks: u64,
    /// Walking direction (yaw) set by the way-finder; `None` = stand (Hunt) or the motion's own walk.
    pub steer: Option<f32>,
    /// Paused (BOT-59): stand where it is, no walk, no turn, whatever the motion kind.
    pub frozen: bool,
    /// The world's ladder volumes (none: the body never climbs).
    // DC-DEFAULT: BOT-61 (proposed)
    pub ladders: Option<Arc<ContainerVolumes>>,
    /// Height of the way-finder's goal (the ladder pitch, [`LADDER_PITCH`]); `None` = climb up.
    pub goal_y: Option<f32>,
    /// BOT-92: the evasive move of this tick while the bot engages (strafe, step back, jump, crouch relative
    /// to the look yaw); `None` = none. Applied only while the way-finder does not steer (a walk keeps its line),
    /// the jump also while walking.
    pub evade: Option<crate::evade::Move>,
    /// BOT-128: the walk along `steer` is a step back (the bot faces the other way: back key, back speed).
    pub backing: bool,
    /// BOT-143: the speed modifiers of the bot's own loadout (the ROM speed rows: held weapon, body row, the
    /// Quarantine override row), as the client's mover uses them; the neutral values outside Quarantine.
    pub mods: SpeedMods,
    /// BOT-143: the sprint key is held while the body walks forward (the gauge and the server's permission decide
    /// whether it sprints).
    pub sprint: bool,
    /// The server's sprint permission (the last `GS_SPRINT_ALLOWED`).
    pub sprint_allowed: bool,
    touched: Vec<Container>,
    /// BOT-204 (`--style human`): a jump the evasive move asks for is kept until a fixed step takes it; off (classic):
    /// a jump asked for on an [`Body::advance`] that runs no step is gone with that call.
    pub keep_jump: bool,
    /// BOT-233 (human style): walk, not run (no steps heard; AUDIO_2009.md §14.2).
    pub quiet: bool,
    /// BOT-204: the jump kept for the next fixed step.
    jump_due: bool,
}

/// A flat floor at height `y` (half a million units across).
// DC-DEFAULT: BOT-2 (proposed) flat floor under the spawn point when no ROM world was loaded
pub fn flat_floor(y: f32) -> CollisionWorld {
    let e = 500_000.0;
    let c = [
        V3::new(-e, y, -e),
        V3::new(-e, y, e),
        V3::new(e, y, e),
        V3::new(e, y, -e),
    ];
    CollisionWorld::from_parts(
        vec![CollModel::from_polys(&[ConvexPoly::from_corners(
            c.to_vec(),
            SURF_SOLID,
        )])],
        &[],
    )
}

impl Body {
    /// A body at `spawn` (the object's position, the box centre) with half extents `dims`, stepped at `hz`.
    pub fn new(
        spawn: [f32; 3],
        dims: [f32; 3],
        yaw: f32,
        kind: MotionKind,
        hz: u32,
        rom_world: Option<Arc<CollisionWorld>>,
    ) -> Body {
        let params = MovementParams::default();
        let d = V3::from_array(dims);
        let shape = dc_sim::Cylinder::from_dims(d);
        let at = V3::from_array(spawn);
        // a spawn point may sit at floor level: search from half a box above it (from the point itself when that
        // start overlaps geometry). A world without a floor under the spawn point (no geometry there, or none at
        // all) gets the flat floor.
        let above = at + V3::new(0.0, dims[1], 0.0);
        let landing = |w: &CollisionWorld| -> Option<V3> {
            let start = if w.overlaps(&shape, above) { at } else { above };
            let end = start - V3::new(0.0, FLOOR_SEARCH, 0.0);
            w.sweep(&shape, start, end)
                .map(|h| start + (end - start) * h.t)
        };
        let (world, pos, rom) = match rom_world.map(|w| (landing(&w), w)) {
            Some((Some(p), w)) => (w, p, true),
            _ => (Arc::new(flat_floor(spawn[1] - dims[1])), at, false),
        };
        let state = PlayerState::new(pos, d, &params);
        Body {
            params,
            state,
            clock: FixedStep::new(hz),
            angles: [0.0, yaw, 0.0],
            kind,
            world,
            rom_world: rom,
            ticks: 0,
            steer: None,
            frozen: false,
            ladders: None,
            goal_y: None,
            evade: None,
            backing: false,
            mods: SpeedMods::default(),
            sprint: false,
            sprint_allowed: false,
            touched: Vec::new(),
            keep_jump: false,
            quiet: false,
            jump_due: false,
        }
    }

    /// BOT-110: the collision set changed (the server's objects switched world models on or off): the body moves
    /// on the new set from now on, and a standing contact with a model in `gone` is dropped so the body falls.
    pub fn set_world(&mut self, world: Arc<CollisionWorld>, gone: &[u32]) {
        if !self.rom_world {
            return;
        }
        self.world = world;
        self.state.detach_from_models(gone);
    }

    /// BOT-92: the evasive move in force (none while frozen).
    fn evading(&self) -> Option<crate::evade::Move> {
        (!self.frozen).then_some(self.evade).flatten()
    }

    fn input(&self) -> TickInput<'static> {
        let walk = !self.frozen && (self.kind == MotionKind::Circle || self.steer.is_some());
        let ev = self.evading();
        // the strafe, the step back and the crouch hold the ground while nothing steers; the jump goes either way
        let side = ev.filter(|_| self.steer.is_none());
        let back = walk && self.backing && self.steer.is_some();
        TickInput {
            commands: Commands {
                // BOT-170: a push walks toward the target while it strafes
                forward: (walk && !back) || side.is_some_and(|e| e.push && !e.back),
                backward: back || side.is_some_and(|e| e.back),
                left: side.is_some_and(|e| e.strafe < 0 && !e.back),
                right: side.is_some_and(|e| e.strafe > 0 && !e.back),
                jump: ev.is_some_and(|e| e.jump),
                crouch: side.is_some_and(|e| e.crouch),
                // the way-finder runs, as players do (control word RUN 0x200, OBSERVED tdm4 0xa01 while walking)
                run: (self.kind == MotionKind::Hunt && self.steer.is_some() && !self.quiet) || side.is_some(),
                // BOT-143: the sprint key with a forward walk only
                sprint: self.sprint && walk && !back && self.kind == MotionKind::Hunt,
                ..Commands::default()
            },
            yaw: match side {
                Some(e) => e.yaw,
                // a step back along the walk: the back key with the yaw turned round
                None if back => self
                    .steer
                    .map_or(self.angles[1], |s| s + std::f32::consts::PI),
                None => self.steer.unwrap_or(self.angles[1]),
            },
            pitch: if walk && self.state.on_ladder {
                self.ladder_pitch()
            } else {
                self.angles[0]
            },
            ctrl_state: 1,
            mods: self.mods,
            sprint_allowed: self.sprint_allowed,
            ..TickInput::default()
        }
    }

    /// The walking pitch on a ladder: up unless the goal is clearly below the body.
    // DC-DEFAULT: BOT-61 (proposed)
    fn ladder_pitch(&self) -> f32 {
        match self.goal_y {
            Some(g) if g < self.state.pos.y - LADDER_LEVEL_BAND => LADDER_PITCH,
            _ => -LADDER_PITCH,
        }
    }

    /// Advances by `elapsed_us` of wall time (whole fixed steps only). BOT-204: with [`Body::keep_jump`] a jump the
    /// evasive move asks for is kept until a step takes it (a call shorter than a step takes none, and the caller
    /// sets the move again on its next call).
    // DC-DEFAULT: BOT-204 (proposed) kept with `--style human`, dropped with classic
    pub fn advance(&mut self, elapsed_us: u64) {
        if self.keep_jump && self.evading().is_some_and(|e| e.jump) {
            self.jump_due = true;
        }
        let n = self.clock.advance(elapsed_us);
        let dt = self.clock.dt();
        for _ in 0..n {
            if self.kind == MotionKind::Circle && !self.frozen {
                self.angles[1] = (self.angles[1]
                    + std::f32::consts::TAU * dt / CIRCLE_TURN_SECONDS)
                    % std::f32::consts::TAU;
            }
            let mut input = self.input();
            // BOT-204: the kept jump (never set without `keep_jump`)
            if std::mem::take(&mut self.jump_due) && !self.frozen {
                input.commands.jump = true;
            }
            if let Some(l) = &self.ladders {
                l.touched(&self.state.shape(), self.state.pos, &mut self.touched);
            }
            input.containers = &self.touched;
            self.state.step(&self.params, &*self.world, &input, dt);
            self.ticks += 1;
        }
    }

    /// A server teleport (0xa0 flag 0x0020): new `move_seq`, position and box.
    // SPEC: MOVEMENT_2009.md §12.4 (flag 0x0020)
    pub fn teleport(&mut self, seq: u8, pos: [f32; 3], dims: [f32; 3]) {
        self.state.move_seq = seq;
        self.jump_due = false;
        self.state.pos = V3::from_array(pos);
        self.state.vel = V3::ZERO;
        self.state.acc = V3::ZERO;
        if dims.iter().all(|d| *d > 0.0 && d.is_finite()) {
            self.state.dims = V3::from_array(dims);
            self.state.stand_dims = V3::from_array(dims);
        }
        if !self.rom_world {
            self.world = Arc::new(flat_floor(pos[1] - self.state.dims.y));
        }
    }

    pub fn pos(&self) -> [f32; 3] {
        let p = self.state.pos;
        [p.x, p.y, p.z]
    }

    pub fn vel(&self) -> [f32; 3] {
        let v = self.state.vel;
        [v.x, v.y, v.z]
    }

    /// On a ladder (the movement's ladder contact).
    pub fn on_ladder(&self) -> bool {
        self.state.on_ladder
    }

    pub fn on_ground(&self) -> bool {
        self.state.on_ground
    }

    /// BOT-196: whether a jump pressed now leaves the ground: on its feet (not on a ladder, not in a jump's flight),
    /// standing tall and with no crouch eye offset left (the movement drops the jump key otherwise).
    pub fn can_jump(&self) -> bool {
        let s = &self.state;
        s.on_ground
            && !s.on_ladder
            && !s.jump_flag
            && s.eye_dip == 0.0
            && s.stand_dims.y - self.params.jump_box_margin <= s.dims.y
    }

    /// BOT-143: the sprint gauge as (value, full) (`None`: no gauge rule) and what it did last step.
    pub fn gauge(&self) -> (Option<(f32, i32)>, GaugeMode) {
        let rates = self.mods.stamina;
        (
            self.state.stamina.level(rates).zip(rates.map(|r| r.max)),
            self.state.stamina.mode,
        )
    }

    /// BOT-143: the gauge starts full (a new life, a new round).
    pub fn refill_gauge(&mut self) {
        self.state.stamina.refill();
    }

    /// The control word the movement used last (mover+0x24: RUN, ANY_MOVE, ...).
    pub fn controls(&self) -> u32 {
        self.state.controls
    }

    /// In the air after a jump, from the take-off to the next real contact (dc-sim's whole-flight state, not
    /// mover+0x80: that flag ends one step after the take-off, `PlayerState::jump_flag`).
    // DC-DEFAULT: SIM-20 (proposed) the fire cone reads the whole-flight state
    pub fn jumping(&self) -> bool {
        self.state.jumping
    }

    /// The aim rotation built from pitch and yaw (the shared simulation's camera convention, PLAUSIBLE for the
    /// 2009 Euler builder), as `quat128` components x, y, z, w.
    // SPEC: GAME_MESSAGES_2009_C2S.md §2.1 (aim_q: rotation built from local_player+0x48, +0x4c, +0x50)
    // SPEC: MOVEMENT_2009.md §13.2 step 7 (rotation order PLAUSIBLY yaw about +Y, pitch about +X)
    pub fn aim_quat(&self) -> [f32; 4] {
        let q = dc_sim::Quat::from_yaw_pitch(self.angles[1], self.angles[0]);
        [q.x, q.y, q.z, q.w]
    }

    /// Where the body would be after running in direction `yaw` for `secs` seconds, simulated on a copy (the
    /// way-finder's probe: the same movement code, so a free direction is one the body can really take).
    pub fn probe_walk(&self, yaw: f32, secs: f32) -> [f32; 3] {
        let mut b = self.clone();
        b.kind = MotionKind::Hunt;
        b.frozen = false;
        b.steer = Some(yaw);
        // whole steps one at a time (the fixed-step clock catches up only a few steps per call)
        let dt_us = (1e6 / self.clock.hz().max(1) as f32).ceil() as u64;
        let n = (secs.max(0.0) * self.clock.hz() as f32).round() as u32;
        for _ in 0..n {
            b.advance(dt_us);
        }
        b.pos()
    }

    /// BOT-116 / BOT-134: the places the body passes in `secs` seconds of a move, simulated on a copy (the movement
    /// code): walking along `steer` (`None`: no walk) with the evasive move `evade` (its jump on the first step only),
    /// sampled `samples` times evenly (the last at the end). The danger checks look at every sample, so a move whose
    /// way crosses a kill volume or a drop is no safe move even when it ends on a floor.
    // DC-DEFAULT: BOT-134 (proposed)
    pub fn probe_path(
        &self,
        steer: Option<f32>,
        evade: Option<crate::evade::Move>,
        secs: f32,
        samples: usize,
    ) -> Vec<[f32; 3]> {
        self.probe_path_ladder(steer, evade, secs, samples)
            .into_iter()
            .map(|(p, _)| p)
            .collect()
    }

    /// BOT-181: [`Self::probe_path`] with, at each place, whether the copy is on a ladder there or touches one (a body
    /// climbing down a ladder hangs over its drop without danger).
    // DC-DEFAULT: BOT-181 (proposed)
    pub fn probe_path_ladder(
        &self,
        steer: Option<f32>,
        evade: Option<crate::evade::Move>,
        secs: f32,
        samples: usize,
    ) -> Vec<([f32; 3], bool)> {
        let mut b = self.clone();
        b.kind = MotionKind::Hunt;
        b.frozen = false;
        b.steer = steer;
        b.evade = evade;
        let dt_us = (1e6 / self.clock.hz().max(1) as f32).ceil() as u64;
        let n = ((secs.max(0.0) * self.clock.hz() as f32).round() as usize).max(1);
        let every = (n / samples.max(1)).max(1);
        let mut out = Vec::with_capacity(samples + 1);
        for i in 0..n {
            b.advance(dt_us);
            if let Some(e) = b.evade.as_mut() {
                e.jump = false;
            }
            if (i + 1) % every == 0 || i + 1 == n {
                // (touching a ladder volume counts: the step off the top onto the rungs)
                out.push((b.pos(), b.on_ladder() || !b.touched.is_empty()));
            }
        }
        out
    }

    /// BOT-159: the places the body passes in `secs` seconds walking along `steer`, jumping once when
    /// [`Self::escape_jump_due`] says so (`jump`: none, at once, or where the walk is blocked), sampled `samples` times
    /// evenly (the last at the end), as [`Self::probe_path`].
    // DC-DEFAULT: BOT-159 (proposed)
    pub fn probe_escape(
        &self,
        steer: f32,
        jump: crate::evade::EscapeJump,
        secs: f32,
        samples: usize,
    ) -> Vec<[f32; 3]> {
        let mut b = self.clone();
        b.kind = MotionKind::Hunt;
        b.frozen = false;
        b.steer = Some(steer);
        b.evade = None;
        let dt_us = (1e6 / self.clock.hz().max(1) as f32).ceil() as u64;
        let n = ((secs.max(0.0) * self.clock.hz() as f32).round() as usize).max(1);
        let every = (n / samples.max(1)).max(1);
        let mut out = Vec::with_capacity(samples + 1);
        let mut jumped = false;
        let hz = self.clock.hz().max(1) as f32;
        let back = ((crate::evade::ESCAPE_BLOCK_SECS * hz).round() as usize).max(1);
        let mut seen: Vec<[f32; 3]> = Vec::with_capacity(n + 1);
        seen.push(b.pos());
        for i in 0..n {
            let t = i as f32 / hz;
            let p = b.pos();
            let q = seen[seen.len().saturating_sub(back + 1)];
            let speed = (p[0] - q[0]).hypot(p[2] - q[2]) / crate::evade::ESCAPE_BLOCK_SECS;
            b.evade = (!jumped && b.escape_jump_due(jump, t, speed)).then(|| {
                jumped = true;
                crate::evade::Move {
                    yaw: steer,
                    strafe: 0,
                    back: false,
                    jump: true,
                    crouch: false,
                    push: false,
                    note: None,
                }
            });
            b.advance(dt_us);
            seen.push(b.pos());
            if (i + 1) % every == 0 || i + 1 == n {
                out.push(b.pos());
            }
        }
        out
    }

    /// BOT-159: whether the body walking the way off an island `t` seconds in jumps now: at once, or (where the walk
    /// is blocked) on the ground after [`crate::evade::ESCAPE_BLOCK_SECS`] with a flat speed (`speed`, the way the
    /// body made over the last [`crate::evade::ESCAPE_BLOCK_SECS`]) under [`crate::evade::ESCAPE_BLOCK_SPEED`]
    /// (against a bar or a ledge face).
    pub fn escape_jump_due(&self, jump: crate::evade::EscapeJump, t: f32, speed: f32) -> bool {
        use crate::evade::EscapeJump;
        match jump {
            EscapeJump::No => false,
            EscapeJump::Start => true,
            EscapeJump::Blocked => {
                t >= crate::evade::ESCAPE_BLOCK_SECS
                    && self.state.on_ground
                    && speed < crate::evade::ESCAPE_BLOCK_SPEED
            }
        }
    }

    /// Current half extents of the body box.
    pub fn dims(&self) -> [f32; 3] {
        let d = self.state.dims;
        [d.x, d.y, d.z]
    }

    pub fn move_seq(&self) -> u8 {
        self.state.move_seq
    }

    /// The player-update fields at client time `time` (seconds).
    // SPEC: GAME_MESSAGES_2009_C2S.md §2.1 (control word = mover+0x24; trailer of MOVEMENT_2009.md §12.2)
    pub fn update(&self, time: f32) -> MoveReport {
        let mut control = self.state.controls;
        if !self.frozen && (self.kind == MotionKind::Circle || self.steer.is_some()) {
            control |= if self.backing && self.steer.is_some() {
                bits::BACK
            } else {
                bits::FWD
            };
        }
        // BOT-92: the evasive move's own control bits
        if let Some(e) = self.evading() {
            if self.steer.is_none() {
                if e.push && !e.back {
                    control |= bits::FWD;
                }
                if e.back {
                    control |= bits::BACK;
                } else if e.strafe < 0 {
                    control |= bits::LEFT;
                } else if e.strafe > 0 {
                    control |= bits::RIGHT;
                }
                if e.crouch {
                    control |= bits::CROUCH;
                }
                control |= bits::RUN;
            }
            if e.jump {
                control |= bits::JUMP;
            }
        }
        MoveReport {
            angles: self.angles,
            // DC-DEFAULT: BOT-3 (proposed) profile, look and aux words the bot does not have are sent as 0
            aux: [0; 6],
            aim: None,
            control,
            trailer: MoveTrailer {
                move_seq: self.state.move_seq,
                pos: self.pos(),
                vel: self.vel(),
                time,
                on_ground: self.state.on_ground as u8,
                // BOT-181: 200 on a ladder (before, always 0: a Waverider bot climbing down its spawn ladder took the
                // 813-unit descent as one fall and died at the foot)
                surface: if self.state.on_ladder {
                    LADDER_SURFACE
                } else {
                    0
                },
                standing: STANDING_NONE,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BOT-204: the session's loop runs more often than the mover steps (60 Hz) and sets the evasive move again on
    /// every run; a jump asked for on a run that ends before the next fixed step is gone on the next run, so a part
    /// of the stuck jumps, face jumps and evasive jumps never leaves the ground. With `keep_jump` (`--style human`)
    /// the jump is kept for the next step, once; without it (classic) the body stays on the floor, as before.
    #[test]
    fn a_jump_asked_for_between_two_fixed_steps_is_taken_at_the_next_one() {
        let rise = |keep: bool| {
            let mut b = Body::new([0.0, 50.0, 0.0], BOT_STAND_DIMS, 0.0, MotionKind::Hunt, 60, None);
            b.keep_jump = keep;
            for _ in 0..30 {
                b.advance(16_667);
            }
            assert!(b.can_jump());
            let y0 = b.pos()[1];
            b.evade = Some(crate::evade::Move {
                yaw: 0.0,
                strafe: 0,
                back: false,
                jump: true,
                crouch: false,
                push: false,
                note: None,
            });
            // a run of the loop that ends before the next fixed step, then the next run without the jump
            let ticks = b.ticks;
            b.advance(8_000);
            assert_eq!(b.ticks, ticks, "no fixed step in 8 ms");
            b.evade = None;
            let mut top = y0;
            for _ in 0..30 {
                b.advance(8_000);
                top = top.max(b.pos()[1]);
            }
            // back on the floor it stays there: one jump only
            for _ in 0..60 {
                b.advance(8_000);
            }
            let y1 = b.pos()[1];
            let mut again = y1;
            for _ in 0..60 {
                b.advance(8_000);
                again = again.max(b.pos()[1]);
            }
            assert!((again - y1).abs() < 0.5 && (y1 - y0).abs() < 0.5, "{y0} {y1} {again}");
            top - y0
        };
        assert!(rise(true) > 40.0, "the body jumped: rose {} units", rise(true));
        assert!(rise(false) < 0.5, "classic: the jump is dropped as before ({} units)", rise(false));
    }

    #[test]
    fn a_frozen_body_stands_still_and_sends_no_walk_control() {
        let mut b = Body::new(
            [10.0, 100.0, 20.0],
            BOT_STAND_DIMS,
            0.0,
            MotionKind::Circle,
            60,
            None,
        );
        b.advance(1_000_000);
        assert!(b.update(0.0).control & bits::FWD != 0);
        b.frozen = true;
        for _ in 0..300 {
            b.advance(16_000); // the walk's momentum runs out
        }
        let walked = b.pos();
        let yaw = b.angles[1];
        for _ in 0..120 {
            b.advance(16_000);
        }
        let p = b.pos();
        assert!(
            (p[0] - walked[0]).abs() < 1e-3 && (p[2] - walked[2]).abs() < 1e-3,
            "{walked:?} {p:?}"
        );
        assert_eq!(b.angles[1], yaw);
        assert_eq!(b.update(0.0).control & bits::FWD, 0);
        b.frozen = false;
        assert!(b.update(0.0).control & bits::FWD != 0);
    }

    /// BOT-181: a body on a ladder names the ladder surface in its trailer, so the game server starts no fall on
    /// its way down; off the ladder it names none.
    #[test]
    fn a_body_on_a_ladder_sends_the_ladder_surface() {
        let ladder = dc_sim::ConvexVolume::from_box(V3::new(-20.0, -10.0, 10.0), V3::new(20.0, 900.0, 30.0));
        let mut b = Body::new(
            [0.0, 840.0, 0.0],
            BOT_STAND_DIMS,
            0.0,
            MotionKind::Hunt,
            60,
            None,
        );
        assert_eq!(b.update(0.0).trailer.surface, 0, "off the ladder");
        b.ladders = Some(Arc::new(ContainerVolumes {
            volumes: vec![(ladder, Container::ladder())],
        }));
        b.goal_y = Some(0.0);
        b.steer = Some(0.0);
        let mut seen = false;
        for _ in 0..120 {
            b.advance(1_000_000 / 60);
            let t = b.update(0.0).trailer;
            if b.on_ladder() {
                seen = true;
                assert_eq!(t.surface, LADDER_SURFACE);
            } else {
                assert_eq!(t.surface, 0);
            }
        }
        assert!(seen, "the body touched the ladder: {:?}", b.pos());
    }

    /// BOT-128: a body backing along its walk moves the walk's way with the back key (and not faster than a
    /// forward walk).
    #[test]
    fn a_backing_body_walks_its_way_with_the_back_key() {
        let walk = |backing: bool| {
            let mut b = Body::new(
                [0.0, 40.0, 0.0],
                BOT_STAND_DIMS,
                0.0,
                MotionKind::Hunt,
                60,
                None,
            );
            for _ in 0..60 {
                b.advance(1_000_000 / 60);
            }
            let start = b.pos();
            b.steer = Some(0.0);
            b.backing = backing;
            for _ in 0..60 {
                b.advance(1_000_000 / 60);
            }
            let p = b.pos();
            let c = b.update(0.0).control;
            ([p[0] - start[0], p[2] - start[2]], c)
        };
        let (fwd, cf) = walk(false);
        let (back, cb) = walk(true);
        assert!(cf & bits::FWD != 0 && cf & bits::BACK == 0);
        assert!(cb & bits::BACK != 0 && cb & bits::FWD == 0);
        let len = |v: [f32; 2]| v[0].hypot(v[1]);
        assert!(len(back) > 50.0, "{fwd:?} {back:?}");
        assert!(
            back[0] * fwd[0] + back[1] * fwd[1] > 0.9 * len(back) * len(fwd),
            "{fwd:?} {back:?}"
        );
        assert!(len(back) <= len(fwd) + 1.0, "{fwd:?} {back:?}");
    }

    /// BOT-143: an infected body (the override row's MovePenalty -0.18) walking forward outruns a human backing away
    /// with neutral modifiers, and with the sprint key (and the server's permission) by far; without the permission
    /// the sprint key runs at run speed. Units per second over 2 s after a 1 s run-up.
    #[test]
    fn an_infected_body_outruns_a_backing_human_and_sprints_faster() {
        let speed = |mods: SpeedMods, backing: bool, sprint: bool, allowed: bool| -> f32 {
            let mut b = Body::new(
                [0.0, 40.0, 0.0],
                BOT_STAND_DIMS,
                0.0,
                MotionKind::Hunt,
                60,
                None,
            );
            for _ in 0..30 {
                b.advance(1_000_000 / 60);
            }
            b.mods = mods;
            b.steer = Some(0.0);
            b.backing = backing;
            b.sprint = sprint;
            b.sprint_allowed = allowed;
            for _ in 0..60 {
                b.advance(1_000_000 / 60);
            }
            let a = b.pos();
            for _ in 0..120 {
                b.advance(1_000_000 / 60);
            }
            let p = b.pos();
            (p[0] - a[0]).hypot(p[2] - a[2]) / 2.0
        };
        let infected = SpeedMods {
            penalty: -0.18,
            ..SpeedMods::default()
        };
        let human = speed(SpeedMods::default(), true, false, true);
        let run = speed(infected, false, false, true);
        let sprint = speed(infected, false, true, true);
        let refused = speed(infected, false, true, false);
        assert!(
            run >= 1.15 * human,
            "infected {run} u/s vs backing {human} u/s"
        );
        assert!(sprint >= 1.3 * run, "sprint {sprint} u/s vs run {run} u/s");
        assert!((refused - run).abs() < 2.0, "{refused} vs {run}");
    }

    /// Units per second a body walks forward with `mods` (2 s after a 1 s run-up, 60 Hz, flat floor).
    fn walk_speed(mods: SpeedMods) -> f32 {
        let mut b = Body::new(
            [0.0, 40.0, 0.0],
            BOT_STAND_DIMS,
            0.0,
            MotionKind::Hunt,
            60,
            None,
        );
        b.mods = mods;
        b.steer = Some(0.0);
        for _ in 0..60 {
            b.advance(1_000_000 / 60);
        }
        let a = b.pos();
        for _ in 0..120 {
            b.advance(1_000_000 / 60);
        }
        let p = b.pos();
        (p[0] - a[0]).hypot(p[2] - a[2]) / 2.0
    }

    /// BOT-149: the bots' gear rows come from the 0x323 slots (head 4000+, goggles 5000+, backpack 7000+; no head
    /// item = head row 0).
    #[test]
    fn the_gear_rows_come_from_the_equipment_slots() {
        let eq = [20, 1, 0, 7, -1, -1, -1, 2000, -1, 7001, -1, -1, -1, -1, -1];
        assert_eq!(gear_rows(&eq), (Some(0), Some(1), None));
        let eq = [20, 1, 0, 7, 4003, -1, 5002, 2000, -1, -1];
        assert_eq!(gear_rows(&eq), (Some(3), None, Some(2)));
        assert_eq!(gear_rows(&[]), (Some(0), None, None));
    }

    /// BOT-174: the body row comes from the own look's first named model file, and a body row with a lower
    /// `MovePenalty` (a light vest's) moves the bot faster with the same weapon and gear.
    #[test]
    fn the_body_row_of_the_own_look_sets_the_speed() {
        // synthetic rows (no ROM data): body 0 penalty 0.1, body 1 penalty 0.0, one weapon 0.1
        let mut t = dc_sim::SpeedTable::default();
        let body = |p: f32| dc_sim::BodySpeed {
            penalty: p,
            ..Default::default()
        };
        t.bodies = vec![body(0.1), body(0.0)];
        t.override_base = 2;
        t.body_files = vec!["Bodies\\A.ltb".into(), "Bodies\\B.ltb".into()];
        t.weapons.insert(5, 0.1);
        let names = |id: u16| match id {
            7 => Some("bodies/b.LTB"),
            8 => Some("Faces\\F.ltb"),
            _ => None,
        };
        assert_eq!(own_body_row(&t, [0xFFFF, 7, 8], names), Some(1));
        assert_eq!(own_body_row(&t, [8], names), None, "a face file is no body row");
        assert_eq!(own_body_row(&t, [], names), None);
        let gear = (Some(0), None, None);
        let normal = loadout_mods_body(&t, Some(0), Some(5), gear, None, false);
        let light = loadout_mods_body(&t, Some(1), Some(5), gear, None, false);
        assert!((normal.penalty - 0.2).abs() < 1e-6, "{normal:?}");
        assert!((light.penalty - 0.1).abs() < 1e-6, "{light:?}");
        assert!(walk_speed(light) > walk_speed(normal) + 20.0);
        assert_eq!(
            loadout_mods(&t, Some(5), gear, None, false),
            normal,
            "loadout_mods keeps body row 0"
        );
    }

    /// ROM-gated (skipped without CA_ROM), BOT-174: a bot whose look is the light vest's body row runs faster than
    /// with the default body row, rifle in hand, by the difference of the two rows' `MovePenalty`.
    #[test]
    fn rom_the_light_vest_body_runs_faster() {
        let rom = dc_rez::dc_rom::rom_or_skip!();
        let rows = dc_bute::speed::from_vfs(&dc_rez::RezVfs::new(&rom)).expect("speed rows");
        let eq = [20, 1, 0, 7, -1, -1, -1, 2000, -1, 7001, -1, -1, -1, -1, -1];
        let gear = gear_rows(&eq);
        // the fastest of the default body's neighbours stands for a light vest's body (the row is not named here)
        let light = (1..rows.override_base as u32)
            .filter(|r| rows.figure(&dc_sim::Loadout { body: Some(*r), ..Default::default() })
                .is_some_and(|f| f.speed_bonus == 0.0))
            .min_by(|a, b| rows.bodies[*a as usize].penalty.total_cmp(&rows.bodies[*b as usize].penalty))
            .expect("a body row");
        let normal = walk_speed(loadout_mods_body(&rows, Some(0), Some(20), gear, None, false));
        let fast = walk_speed(loadout_mods_body(&rows, Some(light), Some(20), gear, None, false));
        eprintln!("body 0 {normal:.1} u/s, body {light} {fast:.1} u/s");
        assert!(fast > normal, "{fast} vs {normal}");
    }

    /// ROM-gated (skipped without CA_ROM), BOT-149: with the bots' lobby loadout (rifle 20, pistol 1, knife 0,
    /// backpack 7001) a bot walks slower than the neutral body with the rifle in hand, faster with the pistol and
    /// fastest with the knife, at `(1 - penalty)` of the neutral speed.
    #[test]
    fn rom_a_rifle_bot_walks_slower_than_with_its_pistol_or_knife() {
        let rom = dc_rez::dc_rom::rom_or_skip!();
        let rows = dc_bute::speed::from_vfs(&dc_rez::RezVfs::new(&rom)).expect("speed rows");
        let eq = [20, 1, 0, 7, -1, -1, -1, 2000, -1, 7001, -1, -1, -1, -1, -1];
        let gear = gear_rows(&eq);
        let neutral = walk_speed(SpeedMods::default());
        let speed = |w: u16| {
            let m = loadout_mods(&rows, Some(w), gear, None, false);
            let v = walk_speed(m);
            eprintln!(
                "weapon {w}: penalty {} -> {v:.1} u/s (neutral {neutral:.1})",
                m.penalty
            );
            assert!(
                (v - neutral * (1.0 - m.penalty)).abs() < 2.0,
                "{w}: {v} vs {neutral} x (1 - {})",
                m.penalty
            );
            v
        };
        let (rifle, pistol, knife) = (speed(20), speed(1), speed(0));
        assert!(rifle < neutral - 30.0, "rifle {rifle} vs neutral {neutral}");
        assert!(pistol > rifle + 5.0, "pistol {pistol} vs rifle {rifle}");
        assert!(knife >= pistol, "knife {knife} vs pistol {pistol}");
    }

    #[test]
    fn standing_body_rests_on_the_flat_floor() {
        let mut b = Body::new(
            [10.0, 100.0, 20.0],
            BOT_STAND_DIMS,
            0.0,
            MotionKind::Stand,
            60,
            None,
        );
        b.advance(2_000_000);
        let p = b.pos();
        assert!(b.on_ground(), "{p:?}");
        assert!((p[1] - 100.0).abs() < 1.0, "{p:?}");
        assert!((p[0] - 10.0).abs() < 1e-3 && (p[2] - 20.0).abs() < 1e-3);
    }

    #[test]
    fn walking_body_moves_on_a_circle() {
        let mut b = Body::new(
            [0.0, 40.0, 0.0],
            BOT_STAND_DIMS,
            0.0,
            MotionKind::Circle,
            60,
            None,
        );
        let mut far = 0.0f32;
        let mut pts = Vec::new();
        for _ in 0..(8 * 60) {
            b.advance(1_000_000 / 60);
            let p = b.pos();
            far = far.max((p[0] * p[0] + p[2] * p[2]).sqrt());
            pts.push(p);
        }
        assert!(far > 20.0, "it walked ({far})");
        // after one full turn the body is back near the start
        let last = pts.last().unwrap();
        assert!(
            (last[0].powi(2) + last[2].powi(2)).sqrt() < far,
            "{last:?} far {far}"
        );
        let u = b.update(1.0);
        assert_eq!(u.control & bits::FWD, bits::FWD);
        assert!(u.trailer.pos.iter().all(|c| c.is_finite()));
    }

    #[test]
    fn teleport_sets_seq_position_and_box() {
        let mut b = Body::new(
            [0.0, 40.0, 0.0],
            BOT_STAND_DIMS,
            0.0,
            MotionKind::Stand,
            60,
            None,
        );
        b.teleport(7, [100.0, 200.0, 300.0], [20.0, 45.0, 20.0]);
        b.advance(500_000);
        assert_eq!(b.move_seq(), 7);
        let p = b.pos();
        assert!(
            (p[1] - 200.0).abs() < 1.0 && (p[0] - 100.0).abs() < 1e-3,
            "{p:?}"
        );
    }

    /// ROM-gated (skipped without CA_ROM): a hunting bot that walks onto a WARHEAD ladder with its goal above
    /// climbs it and stands on the level at its top within 6 s (playtest report: "the bot is stuck halfway up the
    /// ladder": one ladder rises from a pit whose wall the body cannot step up). Every ladder is approached from each
    /// side whose floor lies below the ladder's top; at least one side of every such ladder must climb, and without
    /// the ladder volumes the body stays on its floor.
    // DC-DEFAULT: BOT-61 (proposed)
    #[test]
    fn rom_a_bot_climbs_every_warhead_ladder_to_the_top() {
        let rom = dc_rez::dc_rom::rom_or_skip!();
        let worlds = crate::romworld::RomWorlds::open(&rom).expect("world archive");
        let listed = worlds
            .resolve(b"WARHEAD.DAT")
            .expect("WARHEAD in the archive");
        let w = worlds.load(&listed).expect("WARHEAD loads");
        let dims = [15.0f32, 50.0, 15.0];
        let shape = dc_sim::Cylinder::from_dims(V3::from_array(dims));
        // (start floor, highest feet reached) of a 6 s walk into the ladder from `side`
        let climb =
            |v: &dc_sim::ConvexVolume, side: (f32, f32), ladders: bool| -> Option<(f32, f32)> {
                let mid = (v.lo + v.hi) * 0.5;
                let half = (v.hi - v.lo) * 0.5;
                let at = [
                    mid.x + side.0 * (half.x + dims[0] + 4.0),
                    v.hi.y,
                    mid.z + side.1 * (half.z + dims[2] + 4.0),
                ];
                if w.collision.overlaps(&shape, V3::from_array(at)) {
                    return None;
                }
                let mut b = Body::new(
                    at,
                    dims,
                    0.0,
                    MotionKind::Hunt,
                    60,
                    Some(w.collision.clone()),
                );
                let floor = b.pos()[1] - dims[1];
                // a start on a floor inside the ladder's height (not on the level at its top, not far below it)
                if !b.rom_world || floor > v.hi.y - 40.0 || floor < v.lo.y - 60.0 {
                    return None;
                }
                if ladders {
                    b.ladders = Some(w.ladders.clone());
                }
                let yaw = (mid.x - at[0]).atan2(mid.z - at[2]);
                b.goal_y = Some(v.hi.y + 100.0);
                let mut feet = f32::NEG_INFINITY;
                for _ in 0..360 {
                    b.steer = Some(yaw);
                    b.advance(1_000_000 / 60);
                    feet = feet.max(b.pos()[1] - dims[1]);
                }
                Some((floor, feet))
            };
        let mut tried = 0;
        for (v, _) in &w.ladders.volumes {
            let sides = [(1.0f32, 0.0f32), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)];
            let runs: Vec<_> = sides
                .iter()
                .filter_map(|&s| climb(v, s, true).map(|r| (s, r)))
                .collect();
            if runs.is_empty() {
                continue;
            }
            tried += 1;
            let up = runs.iter().find(|(_, (_, feet))| *feet >= v.hi.y - 40.0);
            let Some((side, (floor, _))) = up else {
                panic!("ladder {:?}..{:?}: no side climbed: {runs:?}", v.lo, v.hi);
            };
            let (_, below) = climb(v, *side, false).expect("same start");
            assert!(
                below < floor + 31.0,
                "without ladders the body rose from {floor} to {below}"
            );
        }
        assert_eq!(
            tried,
            w.ladders.volumes.len(),
            "a start beside every ladder"
        );
    }
    /// BOT-233 / BOT-235: a quiet body walks its way (no run bit: slower), a plain one runs.
    #[test]
    fn a_quiet_body_walks() {
        let speed = |quiet: bool| {
            let mut b = Body::new([0.0, 50.0, 0.0], BOT_STAND_DIMS, 0.0, MotionKind::Hunt, 60, None);
            b.steer = Some(0.0);
            b.quiet = quiet;
            b.advance(1_000_000);
            let run = b.controls() & dc_sim::bits::RUN != 0;
            (b.pos()[2], run)
        };
        let (walked, run) = speed(true);
        assert!(!run);
        let (ran, run) = speed(false);
        assert!(run && ran > walked, "{ran} {walked}");
    }
}
