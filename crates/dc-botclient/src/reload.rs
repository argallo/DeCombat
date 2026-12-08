//! BOT-220..221: reload like a person (`--style human`, BOT-203), sans-IO. A match recording of 2026-12-07 showed
//! every bot reloading only on an empty magazine, almost always with a foe in sight; people reload when it is
//! quiet. The rules, each a [`Verdict`] of [`verdict`] or a step of the shooter's empty-magazine hold:
//!
//! 1. QUIET (BOT-220): no foe seen, no shot of its own and no hit taken for the bot's quiet time, and the magazine
//!    below the bot's top-up share of its size: reload.
//! 2. AFTER A KILL (BOT-220): the bot's kill, a short pause, no other foe in sight and the magazine below its low
//!    share: reload at once (it does not wait for the quiet time).
//! 3. EMPTY IN A FIGHT (BOT-221): the magazine runs dry with a foe in sight: the bot asks its session for a cover
//!    within a short run; given one, it holds the reload until it is hidden there (at most a while), else it
//!    reloads at once, on the move (the fight move strafes toward the cover side while it reloads, BOT-212).
//!
//! The shares and the quiet time differ a little per bot (its seed) and with the level. A reload tops the magazine
//! up from the reserve and keeps the rounds still in it, as the client books it (GAME_MESSAGES_2009_C2S.md §4.2).
//! The classic style keeps the reload on an empty magazine only. A DeCombat bot rule (our own bot design), none of
//! it a 2009 rule.
// Provenance: ORIGINAL (our own bot design; no 2009 behaviour)
// DC-DEFAULT: BOT-220..221 (proposed)

use crate::skill::curve;

type Millis = u32;

fn since(now: Millis, then: Millis) -> u32 {
    now.wrapping_sub(then)
}

/// BOT-220: the tunable anchors, `(level, value)` read with [`crate::skill::curve`].
// DC-DEFAULT: BOT-220 (proposed) the anchors below
pub mod table {
    /// BOT-220: a quiet reload tops up a magazine below this share of its size (a good player keeps it fuller).
    pub const TOP_UP_SHARE: [(u8, f32); 3] = [(0, 0.45), (50, 0.6), (100, 0.75)];
    /// BOT-220: after a kill the magazine counts as low below this share of its size.
    pub const LOW_SHARE: [(u8, f32); 3] = [(0, 0.3), (50, 0.4), (100, 0.5)];
    /// BOT-220: no foe seen, no own shot and no hit taken for this long is quiet, ms.
    pub const QUIET_MS: [(u8, f32); 3] = [(0, 3000.0), (50, 2200.0), (100, 1500.0)];
    /// BOT-220: the pause from the bot's kill to its reload, ms (it sees the foe drop first).
    pub const KILL_PAUSE_MS: [(u8, f32); 3] = [(0, 600.0), (50, 450.0), (100, 300.0)];
}

/// BOT-220: a bot's shares differ from its level's by up to this much either way (its seed).
// DC-DEFAULT: BOT-220 (proposed) +-0.08 of the magazine, quiet time x0.8..1.25
pub const SHARE_JITTER: f32 = 0.08;
pub const QUIET_SPAN: (f32, f32) = (0.8, 1.25);
/// BOT-220: the kill rule holds this long after the kill (a foe in sight all that time: the quiet rule decides
/// later), ms.
// DC-DEFAULT: BOT-220 (proposed) 3000 ms
pub const KILL_WINDOW_MS: u32 = 3000;
/// BOT-221: a cover counts as within a short run up to this far (flat, from the bot), units.
// DC-DEFAULT: BOT-221 (proposed) 350 units (about a second's run)
pub const COVER_RUN_U: f32 = 350.0;
/// BOT-221: the reload waits for the bot to be hidden in its cover at most this long, ms.
// DC-DEFAULT: BOT-221 (proposed) 1500 ms
pub const COVER_HOLD_MS: u32 = 1500;
/// BOT-221: a session that has not answered the ask for cover within this long (no session: a test, a run
/// without a grid) lets the reload begin, ms.
// DC-DEFAULT: BOT-221 (proposed) 150 ms
pub const ASK_MS: u32 = 150;

/// One bot's reload habit: its level's numbers, moved a little by its seed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Habit {
    pub top_up: f32,
    pub low: f32,
    pub quiet_ms: u32,
    pub kill_pause_ms: u32,
}

impl Habit {
    pub fn of(level: u8, seed: u64) -> Self {
        // two draws in -1..1 and one in 0..1 from the seed (a fixed mix: the same bot reloads the same way)
        let mix = |k: u64| {
            let mut x = seed ^ k.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            x ^= x >> 33;
            x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
            x ^= x >> 33;
            (x % 10_000) as f32 / 10_000.0
        };
        let j = SHARE_JITTER * (2.0 * mix(1) - 1.0);
        let q = QUIET_SPAN.0 + (QUIET_SPAN.1 - QUIET_SPAN.0) * mix(2);
        Habit {
            top_up: (curve(&table::TOP_UP_SHARE, level) + j).clamp(0.1, 0.95),
            low: (curve(&table::LOW_SHARE, level) + j).clamp(0.05, 0.9),
            quiet_ms: (curve(&table::QUIET_MS, level) * q).round() as u32,
            kill_pause_ms: curve(&table::KILL_PAUSE_MS, level).round() as u32,
        }
    }
}

/// What the shooter knows at a poll.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Situation {
    pub now: Millis,
    /// Rounds in the magazine, its size, the reserve.
    pub clip: u32,
    pub size: u32,
    pub stock: u32,
    /// An enemy in clear sight at this poll.
    pub foe_in_sight: bool,
    /// The last foe seen, own shot or hit taken (`None`: none this life).
    pub last_contact: Option<Millis>,
    /// The bot's last kill (`None`: none, or the kill rule is spent).
    pub kill_at: Option<Millis>,
    /// A reload already runs, or a gun change, a throw or a knife run holds the gun.
    pub busy: bool,
}

/// Why a reload begins now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Stay,
    /// BOT-220 (1).
    Quiet,
    /// BOT-220 (2).
    AfterKill,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Stay => "stay",
            Verdict::Quiet => "quiet",
            Verdict::AfterKill => "after_kill",
        }
    }
}

/// BOT-220: whether a reload begins now, and why.
pub fn verdict(h: &Habit, s: &Situation) -> Verdict {
    if s.busy || s.stock == 0 || s.size == 0 || s.clip >= s.size || s.foe_in_sight {
        return Verdict::Stay;
    }
    let share = s.clip as f32 / s.size as f32;
    if let Some(k) = s.kill_at {
        let ago = since(s.now, k);
        if ago >= h.kill_pause_ms && ago <= KILL_WINDOW_MS && share < h.low {
            return Verdict::AfterKill;
        }
    }
    let quiet = s.last_contact.is_none_or(|t| since(s.now, t) >= h.quiet_ms);
    if quiet && share < h.top_up {
        return Verdict::Quiet;
    }
    Verdict::Stay
}

/// BOT-220: the rounds a reload moves into a magazine of `size` holding `clip`, from a reserve of `stock`.
pub fn top_up(clip: u32, size: u32, stock: u32) -> u32 {
    size.saturating_sub(clip).min(stock)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calm(now: Millis, clip: u32) -> Situation {
        Situation {
            now,
            clip,
            size: 30,
            stock: 90,
            foe_in_sight: false,
            last_contact: Some(0),
            kill_at: None,
            busy: false,
        }
    }

    /// BOT-220 (1): a magazine below the top-up share is reloaded once it has been quiet for the bot's quiet time;
    /// not sooner, not with a foe in sight, not when it is full enough, busy, or without a reserve.
    #[test]
    fn a_quiet_moment_tops_up_a_low_magazine() {
        let h = Habit::of(50, 1);
        let low = (h.top_up * 30.0) as u32 - 1;
        assert_eq!(verdict(&h, &calm(h.quiet_ms - 1, low)), Verdict::Stay, "not yet quiet");
        assert_eq!(verdict(&h, &calm(h.quiet_ms, low)), Verdict::Quiet);
        assert_eq!(verdict(&h, &Situation { foe_in_sight: true, ..calm(h.quiet_ms, low) }), Verdict::Stay);
        assert_eq!(verdict(&h, &calm(h.quiet_ms, (h.top_up * 30.0).ceil() as u32 + 1)), Verdict::Stay, "full enough");
        assert_eq!(verdict(&h, &Situation { busy: true, ..calm(h.quiet_ms, low) }), Verdict::Stay);
        assert_eq!(verdict(&h, &Situation { stock: 0, ..calm(h.quiet_ms, low) }), Verdict::Stay);
        assert_eq!(verdict(&h, &calm(h.quiet_ms, 30)), Verdict::Stay, "full");
        // nothing seen this life yet: quiet from the start
        assert_eq!(verdict(&h, &Situation { last_contact: None, ..calm(0, low) }), Verdict::Quiet);
    }

    /// BOT-220 (2): after its kill a bot with a low magazine reloads after a short pause, without waiting for the
    /// quiet time; not with another foe in sight, not with a fuller magazine, not long after the kill.
    #[test]
    fn a_kill_with_a_low_magazine_is_followed_by_a_reload() {
        let h = Habit::of(50, 2);
        let low = ((h.low * 30.0) as u32).saturating_sub(1);
        let s = |now, clip| Situation { kill_at: Some(1000), last_contact: Some(1000), ..calm(now, clip) };
        assert_eq!(verdict(&h, &s(1000 + h.kill_pause_ms - 1, low)), Verdict::Stay, "the pause");
        assert_eq!(verdict(&h, &s(1000 + h.kill_pause_ms, low)), Verdict::AfterKill);
        assert_eq!(verdict(&h, &Situation { foe_in_sight: true, ..s(1000 + h.kill_pause_ms, low) }), Verdict::Stay);
        let mid = ((h.low * 30.0).ceil() as u32 + 1).min((h.top_up * 30.0) as u32);
        assert_eq!(verdict(&h, &s(1000 + h.kill_pause_ms, mid)), Verdict::Stay, "not low");
        let late = 1000 + KILL_WINDOW_MS + 1;
        assert_eq!(
            verdict(&h, &Situation { last_contact: Some(late - 100), ..s(late, low) }),
            Verdict::Stay,
            "the window passed (and not yet quiet)"
        );
    }

    /// BOT-220: the habit follows the level (a good player tops up fuller and sooner) and differs a little per bot.
    #[test]
    fn the_habit_follows_the_level_and_the_bot() {
        let avg = |level: u8| {
            let v: Vec<Habit> = (0..200u64).map(|s| Habit::of(level, s * 7919)).collect();
            let n = v.len() as f32;
            (v.iter().map(|h| h.top_up).sum::<f32>() / n, v.iter().map(|h| h.quiet_ms as f32).sum::<f32>() / n)
        };
        let (s30, q30) = avg(30);
        let (s90, q90) = avg(90);
        assert!(s90 > s30 + 0.1 && q90 < q30 - 300.0, "{s30} {q30} {s90} {q90}");
        let a = Habit::of(50, 11);
        let b = Habit::of(50, 12);
        assert_ne!(a, b);
        assert_eq!(a, Habit::of(50, 11), "the same bot, the same habit");
        for s in 0..200u64 {
            let h = Habit::of(50, s);
            assert!((h.top_up - 0.6).abs() <= SHARE_JITTER + 1e-4 && h.low < h.top_up);
            assert!((1760..=2750).contains(&h.quiet_ms), "{}", h.quiet_ms);
        }
    }

    /// BOT-220: a reload keeps the rounds in the magazine and moves what fits from the reserve.
    #[test]
    fn a_reload_tops_up_from_the_reserve() {
        assert_eq!(top_up(12, 30, 90), 18);
        assert_eq!(top_up(12, 30, 5), 5);
        assert_eq!(top_up(0, 30, 90), 30);
        assert_eq!(top_up(30, 30, 90), 0);
    }
}
