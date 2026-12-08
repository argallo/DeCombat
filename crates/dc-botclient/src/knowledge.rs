//! BOT-226 / BOT-227: what a human-style bot (`--style human`, BOT-203) knows of an enemy, sans-IO. It sees him (a
//! clear line inside its view cone, the shooter's reaction time on top), it remembers where it saw him last (a mark
//! that ages, that the bot pre-aims at and walks to, and that it gives up once checked or old), or it heard his shot
//! (BOT-222's guessed place). Nothing else: no place the server streams for a player behind a wall, nothing a team
//! mate sees (the 2009 radar shows no enemy in a plain match, RADAR_2009.md R-5). A DeCombat bot rule (our own bot
//! design).
// Provenance: ORIGINAL (our own bot design; no 2009 behaviour)
// SPEC: RADAR_2009.md R-5 (an enemy is drawn on the radar only with the accessory or the scanner: no shared sight)
// DC-DEFAULT: BOT-226 (proposed), BOT-227 (proposed)

use std::collections::BTreeMap;

use crate::skill::curve;

type Millis = u32;

fn since(now: Millis, then: Millis) -> u32 {
    now.wrapping_sub(then)
}

/// `a` is after `b` on the wrapping clock.
fn after(a: Millis, b: Millis) -> bool {
    let d = a.wrapping_sub(b);
    d != 0 && d < u32::MAX / 2
}

/// BOT-226: half the view cone, degrees about the view's yaw (flat): an enemy farther off the view is not seen.
// DC-DEFAULT: BOT-226 (proposed) 60 degrees either way (a person's screen and the edge of his eye)
pub const VIEW_HALF_DEG: f32 = 60.0;

/// BOT-227: the tunable anchors, `(level, value)` read with [`crate::skill::curve`].
// DC-DEFAULT: BOT-227 (proposed) the anchors below
pub mod table {
    /// BOT-227: a mark is forgotten this long after it was made, ms.
    pub const KEEP_MS: [(u8, f32); 3] = [(0, 6000.0), (50, 9000.0), (100, 12000.0)];
    /// BOT-227: the bot pre-aims at a sighting mark for this long after it, ms (then it only walks there).
    pub const PREAIM_MS: [(u8, f32); 3] = [(0, 1500.0), (50, 2500.0), (100, 3500.0)];
}

/// BOT-227: a mark the bot walked to within this flat distance (and still sees no one) is checked: given up.
// DC-DEFAULT: BOT-227 (proposed) 150 units, the patrol's reach (BOT-19)
pub const CHECKED_NEAR: f32 = 150.0;
/// BOT-227: ...and only a mark at least this old (an enemy who just stepped behind cover beside the bot is no place
/// checked: the shooter keeps him through a short block, BOT-146 / BOT-208), ms.
// DC-DEFAULT: BOT-227 (proposed) 2000 ms
pub const CHECK_AFTER_MS: u32 = 2000;

/// Whether the flat bearing from `own` to `to` lies within `half_deg` of the view's yaw. No view yet, or a place on
/// the bot's own spot: inside.
pub fn in_view_cone(facing: Option<(f32, f32)>, own: [f32; 3], to: [f32; 3], half_deg: f32) -> bool {
    let Some((yaw, _)) = facing else {
        return true;
    };
    let (dx, dz) = (to[0] - own[0], to[2] - own[2]);
    if dx.hypot(dz) < 1.0 {
        return true;
    }
    crate::skill::wrap_diff(dx.atan2(dz), yaw).abs() <= half_deg.to_radians()
}

/// How the bot came to know of a mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Sight,
    Sound,
}

/// A remembered place of one enemy.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    pub place: [f32; 3],
    /// When it was made (a sound: when the bot's reaction to it ends).
    pub at: Millis,
    pub source: Source,
}

/// BOT-227: one bot's marks, by enemy.
#[derive(Debug, Clone)]
pub struct Memory {
    keep_ms: u32,
    preaim_ms: u32,
    marks: BTreeMap<u8, Mark>,
}

impl Memory {
    pub fn new(level: u8) -> Self {
        Memory {
            keep_ms: curve(&table::KEEP_MS, level).round() as u32,
            preaim_ms: curve(&table::PREAIM_MS, level).round() as u32,
            marks: BTreeMap::new(),
        }
    }

    /// The enemy is seen at `place` now.
    pub fn saw(&mut self, now: Millis, pid: u8, place: [f32; 3]) {
        self.marks.insert(pid, Mark { place, at: now, source: Source::Sight });
    }

    /// The enemy's shot was heard; the bot thinks it came from `guess` and reacts at `react_at`. A fresher sighting
    /// of him is kept.
    pub fn heard(&mut self, now: Millis, pid: u8, guess: [f32; 3], react_at: Millis) {
        if self
            .marks
            .get(&pid)
            .is_some_and(|m| m.source == Source::Sight && since(now, m.at) < 1000)
        {
            return;
        }
        self.marks.insert(pid, Mark { place: guess, at: react_at, source: Source::Sound });
    }

    /// The enemy is down, gone, or the bot's life ended: no mark of him.
    pub fn forget(&mut self, pid: u8) {
        self.marks.remove(&pid);
    }

    pub fn clear(&mut self) {
        self.marks.clear();
    }

    /// Old marks go; a mark the bot stands at while it sees no one is checked and goes too. Returns the enemies
    /// given up by the check.
    pub fn tick(&mut self, now: Millis, own: [f32; 3], sees_anyone: bool) -> Vec<u8> {
        let keep = self.keep_ms;
        self.marks
            .retain(|_, m| after(m.at, now) || since(now, m.at) <= keep);
        let mut checked = Vec::new();
        if !sees_anyone {
            for (pid, m) in &self.marks {
                if !after(m.at, now)
                    && since(now, m.at) >= CHECK_AFTER_MS
                    && (m.place[0] - own[0]).hypot(m.place[2] - own[2]) <= CHECKED_NEAR
                {
                    checked.push(*pid);
                }
            }
            for pid in &checked {
                self.marks.remove(pid);
            }
        }
        checked
    }

    /// The bot knows of this enemy (a live mark; a sound only once its reaction is over).
    pub fn knows(&self, now: Millis, pid: u8) -> Option<Mark> {
        self.marks.get(&pid).copied().filter(|m| !after(m.at, now))
    }

    /// The freshest live mark (the place to go and check), with its enemy.
    pub fn lead(&self, now: Millis) -> Option<(u8, Mark)> {
        self.marks
            .iter()
            .filter(|(_, m)| !after(m.at, now))
            .min_by_key(|(_, m)| since(now, m.at))
            .map(|(p, m)| (*p, *m))
    }

    /// Every live mark, by enemy.
    pub fn lead_all(&self, now: Millis) -> Vec<(u8, Mark)> {
        self.marks
            .iter()
            .filter(|(_, m)| !after(m.at, now))
            .map(|(p, m)| (*p, *m))
            .collect()
    }

    /// The sighting mark to pre-aim at now (the freshest one, while it is young).
    pub fn preaim(&self, now: Millis) -> Option<(u8, Mark)> {
        self.lead(now)
            .filter(|(_, m)| m.source == Source::Sight && since(now, m.at) <= self.preaim_ms)
    }
}

/// BOT-228: what the bot did toward an enemy it had no knowledge of, counted as episodes (one per stretch of polls):
/// shots at him, its aim turned at him, its hunt walk toward his true place. A measure, not a rule: the human style
/// must read 0; the classic style's hunting through walls (BOT-53) and its all-round sight show up here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Blind {
    pub shots: u32,
    pub aims: u32,
    pub walks: u32,
    /// The kinds blind at the last poll (shot, aim, walk): a stretch counts once.
    last: [bool; 3],
}

impl Blind {
    /// This poll's verdicts; returns the kinds that began a new episode now.
    pub fn poll(&mut self, shot: bool, aim: bool, walk: bool) -> [bool; 3] {
        let now = [shot, aim, walk];
        let mut began = [false; 3];
        for i in 0..3 {
            began[i] = now[i] && !self.last[i];
        }
        self.shots += began[0] as u32;
        self.aims += began[1] as u32;
        self.walks += began[2] as u32;
        self.last = now;
        began
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_deg(deg: f32) -> [f32; 3] {
        let a = deg.to_radians();
        [800.0 * a.sin(), 0.0, 800.0 * a.cos()]
    }

    /// BOT-226: the view cone: 60 degrees either way of the view's yaw; no view yet sees all round.
    #[test]
    fn an_enemy_outside_the_view_cone_is_not_seen() {
        let own = [0.0; 3];
        let f = Some((0.0, 0.0));
        assert!(in_view_cone(f, own, at_deg(0.0), VIEW_HALF_DEG));
        assert!(in_view_cone(f, own, at_deg(59.0), VIEW_HALF_DEG));
        assert!(in_view_cone(f, own, at_deg(-59.0), VIEW_HALF_DEG));
        assert!(!in_view_cone(f, own, at_deg(61.0), VIEW_HALF_DEG));
        assert!(!in_view_cone(f, own, at_deg(180.0), VIEW_HALF_DEG));
        assert!(!in_view_cone(Some((std::f32::consts::PI, 0.0)), own, at_deg(0.0), VIEW_HALF_DEG));
        assert!(in_view_cone(None, own, at_deg(180.0), VIEW_HALF_DEG));
    }

    /// BOT-227: a sighting mark is pre-aimed at while young, led to until checked or old; a sound counts once its
    /// reaction is over and never overwrites a fresh sighting.
    #[test]
    fn a_mark_is_pre_aimed_then_checked_or_forgotten() {
        let mut m = Memory::new(50);
        m.saw(1000, 7, [500.0, 0.0, 0.0]);
        assert_eq!(m.preaim(2000).map(|x| x.0), Some(7));
        assert!(m.preaim(1000 + 2600).is_none(), "level 50 pre-aims 2.5 s");
        assert_eq!(m.lead(5000).map(|x| x.0), Some(7));
        // far from it: kept; at it, seeing no one: checked and given up
        assert!(m.tick(5000, [0.0; 3], false).is_empty());
        assert_eq!(m.tick(5000, [450.0, 0.0, 0.0], true), Vec::<u8>::new(), "a fight: no check");
        assert_eq!(m.tick(5000, [450.0, 0.0, 0.0], false), vec![7]);
        // a fresh mark beside the bot (he just stepped behind cover) is not checked yet
        m.saw(6000, 7, [500.0, 0.0, 0.0]);
        assert!(m.tick(7900, [450.0, 0.0, 0.0], false).is_empty());
        assert_eq!(m.tick(8000, [450.0, 0.0, 0.0], false), vec![7]);
        assert!(m.knows(5000, 7).is_none());
        // old: gone after the keep time
        m.saw(10_000, 8, [500.0, 0.0, 0.0]);
        m.tick(18_900, [0.0; 3], false);
        assert!(m.knows(18_900, 8).is_some());
        m.tick(19_100, [0.0; 3], false);
        assert!(m.knows(19_100, 8).is_none());
        // a sound: known after the reaction; a fresh sighting wins over it
        m.heard(20_000, 9, [0.0, 0.0, 900.0], 20_400);
        assert!(m.knows(20_200, 9).is_none());
        assert_eq!(m.knows(20_400, 9).map(|k| k.source), Some(Source::Sound));
        assert!(m.preaim(20_500).is_none(), "a sound is turned toward by BOT-222, not pre-aimed");
        m.saw(21_000, 9, [10.0, 0.0, 10.0]);
        m.heard(21_500, 9, [0.0, 0.0, 900.0], 21_900);
        assert_eq!(m.knows(22_000, 9).map(|k| k.source), Some(Source::Sight));
    }

    /// BOT-228: a stretch of blind polls is one episode per kind.
    #[test]
    fn blind_stretches_count_once() {
        let mut b = Blind::default();
        b.poll(false, true, true);
        b.poll(false, true, true);
        b.poll(true, true, false);
        b.poll(false, false, false);
        b.poll(false, true, false);
        assert_eq!((b.shots, b.aims, b.walks), (1, 2, 1));
    }
}
