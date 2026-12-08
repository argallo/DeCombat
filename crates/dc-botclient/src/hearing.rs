//! BOT-222: a human-style bot (`--style human`, BOT-203) hears an unseen foe's shot, sans-IO. The 2009 client plays a
//! shot's fire sound from the shot effect every client receives (type 0x06, `crate::fx::ShotEffect`: the shooter's
//! character and the muzzle's place); a positional sound is gone beyond its outer radius (AUDIO_2009.md §5.3), a
//! per-sound number of the ROM's sound attribute table (§9) which the bot does not read, so the range here is our own.
//! The bot turns toward what it heard after a reaction time, and the direction it turns to is off by an error that
//! grows with the distance: it learns a bearing, never the foe's place, until it sees him. A DeCombat bot rule (our
//! own bot design).
// Provenance: ORIGINAL (our own bot design; the sound range is a DC-DEFAULT where the spec leaves it to ROM rows)
// SPEC: AUDIO_2009.md §5.3 (silent beyond a sound's outer radius), §9 (the radius is a per-sound row)
// DC-DEFAULT: BOT-222 (proposed)

use crate::skill::{curve, AimRng};

type Millis = u32;

fn since(now: Millis, then: Millis) -> u32 {
    now.wrapping_sub(then)
}

/// BOT-222: the tunable anchors, `(level, value)` read with [`crate::skill::curve`].
// DC-DEFAULT: BOT-222 (proposed) the anchors below
pub mod table {
    /// BOT-222: a foe's shot is heard within this far, units (the match recorder's "could hear" range is 2500).
    pub const RANGE_U: [(u8, f32); 3] = [(0, 2000.0), (50, 2300.0), (100, 2500.0)];
    /// BOT-222: from the shot to the turn, ms (drawn x0.75..1.25).
    pub const REACT_MS: [(u8, f32); 3] = [(0, 600.0), (50, 420.0), (100, 260.0)];
    /// BOT-222: the bearing's error, at most this many degrees either way near...
    pub const ERR_DEG: [(u8, f32); 3] = [(0, 14.0), (50, 10.0), (100, 6.0)];
    /// ...and this many more per 1000 units of distance.
    pub const ERR_PER_KM_DEG: [(u8, f32); 3] = [(0, 12.0), (50, 8.0), (100, 5.0)];
}

/// BOT-231: a running or jumping foe's footsteps. The 2009 client plays a remote player's steps from the footstep
/// markers of his streamed animation: the run, sprint, jump and landing clips carry them, the walk and crouch clips
/// do not (AUDIO_2009.md §14.2), so a running foe is heard and a walking or crouching one is not. The bot tells a run
/// from the foe's streamed places (his speed over a short sample); the range is our own, as the shot's.
// SPEC: AUDIO_2009.md §14.2 (steps from the run / sprint / jump clips; walk and crouch silent)
// DC-DEFAULT: BOT-231 (proposed) the values below
pub mod steps {
    /// BOT-231: a foe's steps are heard within this far, units.
    pub const RANGE_U: [(u8, f32); 3] = [(0, 700.0), (50, 850.0), (100, 1000.0)];
    /// BOT-231: a foe moving faster than this (flat, units a second) runs (walk 70, crouch 50, run 285: MOVEMENT_2009.md
    /// §2), or rises / falls faster than this (a jump).
    pub const RUN_U_S: f32 = 150.0;
    /// BOT-231: the speed is taken over at least this long, ms.
    pub const SAMPLE_MS: u32 = 150;
}

/// BOT-231: who of the foes runs, from their streamed places.
#[derive(Debug, Clone, Default)]
pub struct Steps {
    last: std::collections::BTreeMap<u8, (Millis, [f32; 3], bool)>,
}

impl Steps {
    /// Foe `pid` is at `pos` now; whether he runs or jumps (his speed over the last sample; false until one is taken).
    pub fn running(&mut self, now: Millis, pid: u8, pos: [f32; 3]) -> bool {
        match self.last.get(&pid).copied() {
            Some((at, from, run)) => {
                let dt = since(now, at);
                if dt < steps::SAMPLE_MS {
                    return run;
                }
                let secs = dt as f32 / 1000.0;
                let flat = (pos[0] - from[0]).hypot(pos[2] - from[2]) / secs;
                let up = (pos[1] - from[1]).abs() / secs;
                // a gap of a second or more (a respawn, a stream pause) is no speed
                let run = dt < 1000 && (flat > steps::RUN_U_S || up > steps::RUN_U_S);
                self.last.insert(pid, (now, pos, run));
                run
            }
            None => {
                self.last.insert(pid, (now, pos, false));
                false
            }
        }
    }

    pub fn forget(&mut self, pid: u8) {
        self.last.remove(&pid);
    }
}

/// BOT-222: the bot looks toward what it heard for this long after the turn begins, ms.
// DC-DEFAULT: BOT-222 (proposed) 2500 ms
pub const HOLD_MS: u32 = 2500;

/// A heard shot: where the bot thinks it came from (a place along the guessed bearing at the guessed distance)
/// and when it turns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heard {
    pub pid: u8,
    pub guess: [f32; 3],
    /// The turn begins at this time (the reaction).
    pub turn_at: Millis,
    /// The bearing's error drawn, degrees (signed).
    pub err_deg: f32,
}

/// One bot's ears.
#[derive(Debug, Clone)]
pub struct Hearing {
    rng: AimRng,
    heard: Option<Heard>,
}

impl Hearing {
    pub fn new(seed: u64) -> Self {
        Hearing {
            rng: AimRng::new(seed ^ 0x6865_6172),
            heard: None,
        }
    }

    /// BOT-222: foe `pid` fired from `from`; the bot's ear is at `ear`. Returns true when the bot heard it (in range).
    /// A shot of the foe it already turns toward keeps the first guess (a burst does not make it look about).
    pub fn hear(&mut self, now: Millis, level: u8, ear: [f32; 3], pid: u8, from: [f32; 3]) -> bool {
        self.hear_within(now, level, ear, pid, from, curve(&table::RANGE_U, level))
    }

    /// BOT-231: as [`Hearing::hear`], a sound heard within `range` (a foe's steps).
    pub fn hear_within(&mut self, now: Millis, level: u8, ear: [f32; 3], pid: u8, from: [f32; 3], range: f32) -> bool {
        let (dx, dy, dz) = (from[0] - ear[0], from[1] - ear[1], from[2] - ear[2]);
        let d = (dx * dx + dy * dy + dz * dz).sqrt();
        if d > range {
            return false;
        }
        if self
            .heard
            .is_some_and(|h| h.pid == pid && since(now, h.turn_at) < HOLD_MS)
        {
            return true;
        }
        let max = curve(&table::ERR_DEG, level) + curve(&table::ERR_PER_KM_DEG, level) * d / 1000.0;
        let err = max * (2.0 * self.rng.unit() - 1.0);
        let (s, c) = err.to_radians().sin_cos();
        // the flat direction turned by the error (y up), the height kept
        let guess = [ear[0] + dx * c + dz * s, from[1], ear[2] - dx * s + dz * c];
        let react = curve(&table::REACT_MS, level) * (0.75 + 0.5 * self.rng.unit());
        self.heard = Some(Heard {
            pid,
            guess,
            turn_at: now.wrapping_add(react.round() as u32),
            err_deg: err,
        });
        true
    }

    /// BOT-222: the place to turn toward now (`None`: nothing heard, the reaction still running, or the hold over).
    pub fn turn_to(&self, now: Millis) -> Option<[f32; 3]> {
        let h = self.heard?;
        let t = since(now, h.turn_at);
        (t <= HOLD_MS).then_some(h.guess)
    }

    /// The last thing heard (its time of turning included).
    pub fn heard(&self) -> Option<Heard> {
        self.heard
    }

    /// Whether the ears are free for a new sound: nothing heard, or the last one's turn is over.
    pub fn free(&self, now: Millis) -> bool {
        self.heard
            .is_none_or(|h| (now.wrapping_sub(h.turn_at) as i32) > HOLD_MS as i32)
    }

    /// Forget it (the foe is seen, the bot died).
    pub fn forget(&mut self) {
        self.heard = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bearing(ear: [f32; 3], p: [f32; 3]) -> f32 {
        (p[0] - ear[0]).atan2(p[2] - ear[2]).to_degrees()
    }

    /// BOT-222: a shot in range is turned toward after the reaction, for the hold; out of range it is not heard.
    #[test]
    fn a_shot_in_range_is_turned_toward_after_a_reaction() {
        let mut h = Hearing::new(1);
        let ear = [0.0, 50.0, 0.0];
        assert!(!h.hear(0, 50, ear, 3, [0.0, 50.0, 2400.0]), "beyond the level's range");
        assert!(h.hear(0, 50, ear, 3, [800.0, 50.0, 0.0]));
        let at = h.heard().unwrap().turn_at;
        assert!((315..=525).contains(&at), "{at}");
        assert_eq!(h.turn_to(at - 1), None, "the reaction");
        let g = h.turn_to(at).unwrap();
        assert!((bearing(ear, g) - 90.0).abs() <= 10.0 + 8.0 * 0.8 + 1e-3, "{}", bearing(ear, g));
        assert_eq!(h.turn_to(at + HOLD_MS + 1), None, "the hold is over");
        // a second shot of the same foe within the hold keeps the guess
        assert!(h.hear(at + 100, 50, ear, 3, [820.0, 50.0, 10.0]));
        assert_eq!(h.turn_to(at + 200), Some(g));
    }

    /// BOT-222: the bearing's error grows with the distance (it learns a direction, never the place).
    #[test]
    fn the_bearing_error_grows_with_the_distance() {
        let spread = |d: f32| {
            let mut h = Hearing::new(7);
            let ear = [0.0, 50.0, 0.0];
            let mut sum = 0.0;
            for i in 0..400u32 {
                h.forget();
                h.hear(i * 10_000, 50, ear, 1, [0.0, 50.0, d]);
                sum += h.heard().unwrap().err_deg.abs();
            }
            sum / 400.0
        };
        let (near, far) = (spread(200.0), spread(2000.0));
        assert!(far > near * 1.8, "{near} {far}");
        assert!(far < 15.0 && near > 3.5, "{near} {far}");
    }
    /// BOT-231: a foe is running when his streamed places move faster than a walk over the sample (or he jumps); a
    /// walk, a crouch, a stand and a long gap are silent.
    #[test]
    fn a_running_foe_is_told_from_a_walking_one() {
        let mut st = Steps::default();
        assert!(!st.running(0, 1, [0.0, 0.0, 0.0]), "no sample yet");
        assert!(!st.running(100, 1, [28.0, 0.0, 0.0]), "the sample is not over");
        assert!(st.running(200, 1, [57.0, 0.0, 0.0]), "285 u/s");
        assert!(!st.running(400, 1, [71.0, 0.0, 0.0]), "70 u/s: a walk");
        assert!(!st.running(600, 1, [71.0, 0.0, 0.0]), "standing");
        assert!(st.running(800, 1, [71.0, 60.0, 0.0]), "a jump");
        assert!(!st.running(3000, 1, [900.0, 0.0, 0.0]), "a gap is no speed");
        // the ears: a step heard within its own range, and only when they are free
        let mut h = Hearing::new(2);
        let ear = [0.0, 50.0, 0.0];
        assert!(h.free(0));
        assert!(!h.hear_within(0, 50, ear, 4, [900.0, 50.0, 0.0], curve(&steps::RANGE_U, 50)));
        assert!(h.hear_within(0, 50, ear, 4, [800.0, 50.0, 0.0], curve(&steps::RANGE_U, 50)));
        assert!(!h.free(100), "turning toward it");
        assert!(h.free(h.heard().unwrap().turn_at + HOLD_MS + 1));
    }
}
