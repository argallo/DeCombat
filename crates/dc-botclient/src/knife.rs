//! BOT-172: the knife run. A player in the 2009 game moves fastest with the knife in hand (every stance and the sprint
//! scale by `1 - p`, `p` taking the held weapon's `MovePenalty`: BOT-149), so on a long quiet walk he puts the rifle
//! away and runs with the knife, and draws the gun again the moment anything is on. The bot does the same: it draws
//! its melee weapon when the rest of the way to its walk goal is long and nothing is in contention, and draws the
//! weapon it put away (with its clip as it was) at once on any sighting, enemy near, hit, team mate killed near it, or
//! when the way left to a contested goal gets short.
//!
//! The switch is an ordinary weapon change (`76 03 02` then `7f`, BOT-126's 700 ms draw before the next shot); the
//! server takes a weapon change at once (no switch delay of its own). A flag carrier keeps his weapons in the 2009
//! game (the 0xc6 flag events set only the carry flag), so a carrier may knife-run home; the bomb carrier does not.
//! This module is a child of [`crate::shooter`] (it reads the shooter's own state).
// DC-DEFAULT: BOT-172 (proposed) start beyond 600 units of way left (skill 100; up to 1000 at skill 0), stop within 400
// BOT-182 (proposed, amends BOT-172) re-arm 5 s, a run lasts 1500 ms unless an enemy is sighted / targeted / a hit, a goal gone
// 1500 ms before "goal" ends it, a start needs no enemy within 1500 units (a stop: 1000)
// of a contested goal, quiet 5 s (no enemy in sight, none streamed within 1000 units, no hit, no team mate killed
// within 1200 units), 2 s between two runs
// SPEC: MOVEMENT_2009.md §7 (the held weapon's speed modifier); GAME_MODES_2009.md §5.5 (0xc6 flag events: the carry
// flag only, no weapon change); GAME_MESSAGES_2009_C2S.md §4.4, §4.5 (the weapon change pair)

use dc_cone::NO_MODS;
use dc_net_engine::time::since;
use dc_net_engine::Millis;
use serde_json::json;

use super::{unseen_reason, Action, HeldWeapon, Shooter, View, FLICKER_MS, SWITCH_DRAW_MS, THROW_SLOT};
use crate::weapon::{WeaponChange, WeaponGrant};

/// A run starts only with at least this much way left to the walk goal (a skill-100 bot; less skilled bots want a
/// longer way, [`start_leg`]).
pub const LEG_START: f32 = 600.0;
/// Extra way a bot wants per skill point below 100 before it starts a run (skill 0: 1000 units).
pub const LEG_PER_SKILL: f32 = 4.0;
/// The gun is drawn again when the way left to a contested goal drops under this.
pub const LEG_STOP: f32 = 400.0;
/// A run starts only this long after the last contact, hit or team mate killed near the bot.
pub const QUIET_MS: u32 = 5000;
/// An enemy streamed (live, in sight or behind a wall) within this distance counts as contact.
pub const HEAR_RANGE: f32 = 1000.0;
/// A team mate killed within this distance counts as contact.
pub const MATE_DOWN_RANGE: f32 = 1200.0;
/// The least time between the end of one run and the start of the next (no flapping at a threshold).
pub const REARM_MS: u32 = 5000;
/// BOT-182: a run lasts at least this long unless an enemy comes into sight (or a target, or a hit).
pub const MIN_RUN_MS: u32 = 1500;
/// BOT-182: a walk goal that is gone or of a kind no run goes toward ends the run only after this long (a hunt goal
/// re-picked every 2 s leaves a gap of a tick or two).
pub const GOAL_GRACE_MS: u32 = 1500;
/// BOT-182: a run starts only with no enemy streamed within this distance (a stop is at [`HEAR_RANGE`]: a hysteresis,
/// so an enemy at the edge does not start and stop the run within a tick).
pub const START_HEAR_RANGE: f32 = 1500.0;

/// BOT-262: the human style's knife run: it starts on a way of [`HUMAN_LEG`] or more, [`HUMAN_QUIET_MS`] after the
/// last contact it knows of (a foe seen, heard or marked within [`HEAR_RANGE`]: not a foe it does not know of) and
/// [`HUMAN_REARM_MS`] after its last run. The recorded people had the knife out 32 % of their travelling time, the
/// bots under 1 %.
// DC-DEFAULT: BOT-262 (proposed) 300 units, 2000 ms, 2000 ms, a mark 3000 ms old at most
pub const HUMAN_LEG: f32 = 300.0;
pub const HUMAN_QUIET_MS: u32 = 2000;
pub const HUMAN_REARM_MS: u32 = 2000;
pub const HUMAN_MARK_MS: u32 = 3000;

/// Goal kinds a run may go on toward: the uncontested walks (any way left keeps the run) ...
pub const FREE_KINDS: [&str; 2] = ["roam", "lost"];
/// ... and the contested ones (the run ends within [`LEG_STOP`] of the goal).
pub const CONTESTED_KINDS: [&str; 4] = ["hunt", "objective", "flag", "idle"];

/// The way a skill `level` bot wants left before it starts a run.
pub fn start_leg(level: u8) -> f32 {
    LEG_START + f32::from(100u8.saturating_sub(level)) * LEG_PER_SKILL
}

/// What the session knows about the bot's walk and its surroundings this tick.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Situation {
    /// The walk goal's kind (`None`: no walk).
    pub kind: Option<&'static str>,
    /// The way left to the walk goal (the planned way, else the straight line).
    pub left: Option<f32>,
    /// The last contact (its kind) and how long ago.
    pub contact: Option<(&'static str, u32)>,
    /// How long ago the bot was last hurt.
    pub hurt_ago: Option<u32>,
    /// How long ago a team mate was killed within [`MATE_DOWN_RANGE`].
    pub mate_down_ago: Option<u32>,
    /// Why no run is allowed at all (the bomb carrier, a mode without runs).
    pub barred: Option<&'static str>,
    /// The bot's skill level.
    pub level: u8,
    /// The shooter may draw the knife now (a gun drawn, a melee weapon granted, no target, no reload, no grenade).
    pub ready: bool,
    /// How long ago the last run ended.
    pub since_stop: Option<u32>,
    /// BOT-182: how long the run has been on (0 when none).
    pub run_ms: u32,
    /// BOT-182: how long the walk has had no goal of a kind a run goes toward (0: it has one now).
    pub goal_lost_ms: u32,
    /// BOT-262: the human style's run (its own thresholds).
    pub human: bool,
    /// BOT-278: a knife gap jump lies on the way ahead (within [`LEAP_DRAW`]), and the body is in the flight of one.
    pub leap_ahead: bool,
    pub leap_flight: bool,
}

/// BOT-278: how far along the way ahead a knife gap jump has the knife drawn (the run-up and the switch fit in it).
// DC-DEFAULT: BOT-278 (proposed) 300 units
pub const LEAP_DRAW: f32 = 300.0;

/// BOT-278: what keeps a bot from starting a knife gap jump (and puts the gun back before one): a foe in sight or
/// aimed at, a hit, within the quiet time. A bot under fire takes the fight (or the grid's other way), not the leap.
fn fight(s: &Situation) -> Option<&'static str> {
    unrest(s).filter(|w| matches!(*w, "sighting" | "target" | "hurt"))
}

/// The run's next step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Start(&'static str),
    Stop(&'static str),
    Stay,
}

/// Why the bot must hold its gun now (contact, a hit, a team mate down, a bar); `None`: quiet.
fn unrest(s: &Situation) -> Option<&'static str> {
    let quiet = if s.human { HUMAN_QUIET_MS } else { QUIET_MS };
    let recent = |ago: Option<u32>| ago.is_some_and(|a| a < quiet);
    if let Some((kind, ago)) = s.contact {
        if ago < quiet {
            return Some(kind);
        }
    }
    if recent(s.hurt_ago) {
        return Some("hurt");
    }
    if recent(s.mate_down_ago) {
        return Some("mate_down");
    }
    s.barred
}

/// BOT-172: start, stop or keep the knife run.
pub fn verdict(knifing: bool, s: &Situation) -> Verdict {
    let free = s.kind.is_some_and(|k| FREE_KINDS.contains(&k));
    let contested = s.kind.is_some_and(|k| CONTESTED_KINDS.contains(&k));
    // BOT-278: the knife held through a knife gap jump's flight; before it, out unless there is a fight (the walk,
    // the mode or the bomb do not matter); after the landing the run goes on by the rules below
    if s.leap_flight {
        return Verdict::Stay;
    }
    if s.leap_ahead {
        return match (knifing, fight(s)) {
            (true, Some(why)) => Verdict::Stop(why),
            (true, None) => Verdict::Stay,
            (false, None) if s.ready => Verdict::Start("leap"),
            (false, _) => Verdict::Stay,
        };
    }
    if knifing {
        if let Some(why) = unrest(s) {
            // an enemy in sight (or aimed at), a hit: the gun at once; the rest waits out the minimum run
            if matches!(why, "sighting" | "target" | "hurt") || s.run_ms >= MIN_RUN_MS {
                return Verdict::Stop(why);
            }
            return Verdict::Stay;
        }
        if s.run_ms < MIN_RUN_MS {
            return Verdict::Stay;
        }
        if !free && !contested {
            return if s.goal_lost_ms >= GOAL_GRACE_MS { Verdict::Stop("goal") } else { Verdict::Stay };
        }
        if contested && s.left.is_none_or(|l| l < LEG_STOP) {
            return Verdict::Stop("near_goal");
        }
        return Verdict::Stay;
    }
    let rested = s
        .since_stop
        .is_none_or(|t| t >= if s.human { HUMAN_REARM_MS } else { REARM_MS });
    let leg = if s.human { HUMAN_LEG } else { start_leg(s.level) };
    if s.ready
        && rested
        && unrest(s).is_none()
        && (free || contested)
        && s.left.is_some_and(|l| l > leg)
    {
        return Verdict::Start("long_leg");
    }
    Verdict::Stay
}

/// The session's side of the run: when it started and ended, the last contact, the last team mate killed near.
#[derive(Debug, Clone, Copy, Default)]
pub struct KnifeState {
    pub started: Option<Millis>,
    pub stopped: Option<Millis>,
    pub contact: Option<(Millis, &'static str)>,
    pub mate_down: Option<(Millis, [f32; 3])>,
    pub runs: u32,
    pub run_ms: u64,
    /// BOT-182: since when the walk has had no goal a run goes toward.
    pub goal_lost: Option<Millis>,
}

impl Shooter {
    /// BOT-172: whether a knife run is on (a gun put away for the melee weapon).
    pub fn knifing(&self) -> bool {
        self.knife_run.is_some()
    }

    /// BOT-278: whether the bot has a melee weapon to draw (a knife gap jump is a way for it).
    pub fn has_melee(&self) -> bool {
        self.melee_grant().is_some()
    }

    /// A granted melee weapon (item type 7, else slot 2) the bot can draw.
    fn melee_grant(&self) -> Option<&WeaponGrant> {
        let melee = |g: &&WeaponGrant| match self.cfg.rom.as_ref().and_then(|r| r.kinds.get(&g.weapon)) {
            Some(k) => *k == dc_bute::arms::TYPE_MELEE,
            None => g.slot == 2,
        };
        self.grants
            .values()
            .filter(|g| g.slot < THROW_SLOT && !self.empty.contains(&g.slot))
            .find(melee)
    }

    /// Whether a run may start now: alive, a gun (not a melee weapon) drawn, a melee weapon granted, no target, no
    /// reload, no grenade under way.
    pub fn knife_ready(&self) -> bool {
        self.alive
            && self.selected
            && self.knife_run.is_none()
            && self.held.is_some_and(|h| !self.is_melee(&h))
            && self.melee_grant().is_some()
            && self.target.is_none()
            && self.reload_until.is_none()
            && self.nade.is_none()
    }

    /// The contact that ends or forbids a run: an enemy in clear sight now (`sighting`), a target (`target`), an enemy
    /// streamed live within `hear` (`near`).
    pub fn contact(&self, now: Millis, view: &View, hear: f32) -> Option<&'static str> {
        if self.vis.values().any(|v| since(now, v.1) <= FLICKER_MS) {
            return Some("sighting");
        }
        if self.target.is_some() {
            return Some("target");
        }
        let own = view.own_pos;
        let near = view
            .players
            .iter()
            .filter(|p| Some(p.pid) != view.own_pid)
            .filter(|p| view.own_team.is_none_or(|t| p.team != t))
            .filter(|p| !self.down.contains_key(&p.pid) && unseen_reason(p).is_none())
            .filter_map(|p| p.pos)
            .any(|p| (p[0] - own[0]).hypot(p[2] - own[2]) <= hear);
        near.then_some("near")
    }

    /// BOT-262: the human style's contact: an enemy in clear sight now, a target, or a mark (seen or heard) younger than
    /// [`HUMAN_MARK_MS`] within `hear`; never a foe it does not know of.
    pub fn contact_known(&self, now: Millis, view: &View, hear: f32) -> Option<&'static str> {
        if self.vis.values().any(|v| since(now, v.1) <= FLICKER_MS) {
            return Some("sighting");
        }
        if self.target.is_some() {
            return Some("target");
        }
        let own = view.own_pos;
        let near = self.memory.lead_all(now).into_iter().any(|(_, m)| {
            since(now, m.at) <= HUMAN_MARK_MS && (m.place[0] - own[0]).hypot(m.place[2] - own[2]) <= hear
        });
        near.then_some("near")
    }

    fn draw(&mut self, now: Millis, h: HeldWeapon, why: &'static str, out: &mut Vec<Action>) {
        self.held = Some(h);
        self.stats.selects += 1;
        self.next_fire = now.wrapping_add(SWITCH_DRAW_MS);
        self.ready_at = None;
        out.push(Action::Event(
            "weapon_select",
            json!({"slot": h.slot, "weapon": h.weapon, "ammo": h.ammo, "clip": h.clip, "clip_size": h.clip_size,
                   "stock": h.stock, "range": h.range, "source": h.source, "knife_run": why,
                   "melee": self.is_melee(&h)}),
        ));
        out.push(Action::Select(WeaponChange {
            slot: h.slot,
            weapon_id: h.weapon,
            aux: h.ammo,
        }));
    }

    /// BOT-172: puts the drawn gun away (kept with its clip) and draws the melee weapon.
    pub fn draw_knife(&mut self, now: Millis) -> Vec<Action> {
        let mut out = Vec::new();
        let (Some(gun), Some(g)) = (self.held, self.melee_grant().copied()) else {
            return out;
        };
        let r = self
            .cfg
            .rom
            .as_ref()
            .and_then(|r| r.get(g.weapon).copied())
            .unwrap_or_default();
        let total = if g.ammo.is_finite() && g.ammo > 0.0 {
            g.ammo as u32
        } else {
            0
        };
        let (clip, stock) = match (g.clip, r.clip) {
            (Some(c), _) => (c, total),
            (None, Some(size)) => (size.min(total), total - size.min(total)),
            (None, None) => (total, 0),
        };
        let knife = HeldWeapon {
            slot: g.slot,
            weapon: g.weapon,
            ammo: g.ammo_kind,
            pellets: dc_cone::pellets(r.pellets, &NO_MODS).max(1),
            clip_size: r.clip.or(g.clip),
            clip,
            stock,
            range: Some(dc_cone::range(r.range, &NO_MODS)),
            source: "knife_run",
            spread: r.spread_params(),
            cone: r.cone,
            cycle_ms: r.cycle_ms,
        };
        self.knife_run = Some(gun);
        self.draw(now, knife, "start", &mut out);
        out
    }

    /// BOT-172: ends the run: the gun put away is drawn again (a sniper rifle too: BOT-114 / BOT-123 go on with it).
    pub fn end_knife(&mut self, now: Millis) -> Vec<Action> {
        let mut out = Vec::new();
        if let Some(gun) = self.knife_run.take() {
            self.draw(now, gun, "stop", &mut out);
        }
        out
    }

    /// BOT-172: the run is over without a draw of the bot's own (a death, a spawn, a new grant made the shooter draw
    /// something else): `true` when one was on.
    pub fn knife_lapsed(&mut self, alive: bool) -> bool {
        let lapsed = self.knife_run.is_some()
            && (!alive || !self.alive || self.held.is_none_or(|h| !self.is_melee(&h)));
        if lapsed {
            self.knife_run = None;
        }
        lapsed
    }
}

#[cfg(test)]
mod tests {
    /// BOT-262: the human style starts on a shorter way, sooner after a contact and after its last run; the classic
    /// thresholds stay.
    #[test]
    fn bot262_the_human_style_runs_on_shorter_quieter_ways() {
        let h = |s: Situation| Situation { human: true, ..s };
        assert_eq!(verdict(false, &h(quiet("roam", 450.0))), Verdict::Start("long_leg"));
        assert_eq!(verdict(false, &quiet("roam", 450.0)), Verdict::Stay);
        let heard = Situation { contact: Some(("near", 2500)), ..quiet("roam", 900.0) };
        assert_eq!(verdict(false, &h(heard)), Verdict::Start("long_leg"));
        assert_eq!(verdict(false, &heard), Verdict::Stay);
        let ran = Situation { since_stop: Some(2500), ..quiet("roam", 900.0) };
        assert_eq!(verdict(false, &h(ran)), Verdict::Start("long_leg"));
        assert_eq!(verdict(false, &ran), Verdict::Stay);
        assert_eq!(verdict(false, &h(Situation { contact: Some(("sighting", 1000)), ..quiet("roam", 900.0) })), Verdict::Stay);
    }

    use std::sync::Arc;

    use super::*;
    use crate::shooter::{RomWeapon, RomWeapons, Seen, ShooterConfig};
    use crate::skill::Skill;

    fn quiet(kind: &'static str, left: f32) -> Situation {
        Situation {
            kind: Some(kind),
            left: Some(left),
            level: 100,
            ready: true,
            ..Situation::default()
        }
    }

    /// BOT-278: a knife gap jump ahead draws the knife on any walk, a short one, in a mode without runs; not under
    /// fire (a foe in sight, a target, a hit): then the gun stays, and comes back if the knife was out. In the flight
    /// the knife stays whatever happens; after the landing the run's own rules hold (a mode without runs: the gun).
    #[test]
    fn bot278_a_knife_gap_jump_has_the_knife_out_unless_there_is_a_fight() {
        let leap = |s: Situation| Situation { leap_ahead: true, ..s };
        let barred = Situation { barred: Some("mode"), ..quiet("objective", 120.0) };
        assert_eq!(verdict(false, &leap(barred)), Verdict::Start("leap"));
        assert_eq!(verdict(false, &leap(Situation { ready: false, ..barred })), Verdict::Stay);
        for (c, ago) in [("sighting", 100), ("target", 100)] {
            let s = Situation { contact: Some((c, ago)), ..barred };
            assert_eq!(verdict(false, &leap(s)), Verdict::Stay, "{c}");
            assert_eq!(verdict(true, &leap(s)), Verdict::Stop(c), "{c}");
            assert_eq!(verdict(true, &Situation { leap_flight: true, ..s }), Verdict::Stay, "{c}");
        }
        let hurt = Situation { hurt_ago: Some(100), ..barred };
        assert_eq!(verdict(false, &leap(hurt)), Verdict::Stay);
        // a foe heard near is no fight
        let heard = Situation { contact: Some(("near", 100)), ..barred };
        assert_eq!(verdict(false, &leap(heard)), Verdict::Start("leap"));
        // landed: the mode's bar puts the gun back once the run's minimum is over
        let landed = Situation { run_ms: MIN_RUN_MS, ..barred };
        assert_eq!(verdict(true, &landed), Verdict::Stop("mode"));
    }

    /// A long quiet walk starts a run; a short one, a recent contact or hit, a team mate down, a bar, a reload or
    /// target (not ready) or a run that just ended does not. A less skilled bot wants a longer way.
    #[test]
    fn a_run_starts_only_on_a_long_quiet_walk() {
        assert_eq!(verdict(false, &quiet("roam", 900.0)), Verdict::Start("long_leg"));
        assert_eq!(verdict(false, &quiet("objective", 700.0)), Verdict::Start("long_leg"));
        assert_eq!(verdict(false, &quiet("roam", 500.0)), Verdict::Stay);
        let no = |s: Situation| assert_eq!(verdict(false, &s), Verdict::Stay, "{s:?}");
        no(Situation { contact: Some(("sighting", 4000)), ..quiet("roam", 900.0) });
        no(Situation { hurt_ago: Some(100), ..quiet("roam", 900.0) });
        no(Situation { mate_down_ago: Some(2000), ..quiet("roam", 900.0) });
        no(Situation { barred: Some("bomb_carrier"), ..quiet("roam", 900.0) });
        no(Situation { ready: false, ..quiet("roam", 900.0) });
        no(Situation { since_stop: Some(1000), ..quiet("roam", 900.0) });
        no(quiet("bomb", 2000.0));
        no(quiet("stand", 2000.0));
        no(Situation { kind: None, left: None, ..quiet("roam", 0.0) });
        // a contact long gone does not count
        let old = Situation { contact: Some(("near", 6000)), hurt_ago: Some(9000), ..quiet("roam", 900.0) };
        assert_eq!(verdict(false, &old), Verdict::Start("long_leg"));
        // skill: 600 at 100, 800 at 50, 1000 at 0
        assert_eq!((start_leg(100), start_leg(50), start_leg(0)), (600.0, 800.0, 1000.0));
        no(Situation { level: 50, ..quiet("roam", 700.0) });
        assert_eq!(
            verdict(false, &Situation { level: 50, ..quiet("roam", 850.0) }),
            Verdict::Start("long_leg")
        );
    }

    /// A run ends at once on contact (its kind is the reason), a hit, a team mate down, a bar, a goal kind no run goes
    /// toward, or near a contested goal; an uncontested walk keeps it to the end.
    #[test]
    fn a_run_stops_on_contact_or_near_a_contested_goal() {
        let stop = |s: Situation| verdict(true, &Situation { run_ms: 3000, ..s });
        assert_eq!(stop(quiet("roam", 900.0)), Verdict::Stay);
        assert_eq!(stop(quiet("roam", 100.0)), Verdict::Stay, "free walk: kept");
        assert_eq!(stop(quiet("hunt", 500.0)), Verdict::Stay, "hysteresis 400..600");
        assert_eq!(stop(quiet("hunt", 350.0)), Verdict::Stop("near_goal"));
        assert_eq!(stop(quiet("flag", 100.0)), Verdict::Stop("near_goal"));
        assert_eq!(
            stop(Situation { contact: Some(("sighting", 0)), ..quiet("roam", 900.0) }),
            Verdict::Stop("sighting")
        );
        assert_eq!(
            stop(Situation { contact: Some(("near", 0)), ..quiet("roam", 900.0) }),
            Verdict::Stop("near")
        );
        assert_eq!(stop(Situation { hurt_ago: Some(0), ..quiet("roam", 900.0) }), Verdict::Stop("hurt"));
        assert_eq!(
            stop(Situation { mate_down_ago: Some(10), ..quiet("roam", 900.0) }),
            Verdict::Stop("mate_down")
        );
        assert_eq!(
            stop(Situation { barred: Some("bomb_carrier"), ..quiet("roam", 900.0) }),
            Verdict::Stop("bomb_carrier")
        );
        let old = |s: Situation| Situation { run_ms: 3000, goal_lost_ms: 3000, ..s };
        assert_eq!(stop(old(quiet("stand", 900.0))), Verdict::Stop("goal"));
        assert_eq!(stop(old(Situation { kind: None, ..quiet("roam", 900.0) })), Verdict::Stop("goal"));
    }

    /// BOT-182: a run is steady: re-arm after 5 s, a goal gap shorter than the grace or a minimum run keeps it, and an
    /// enemy in sight (or a hit) ends it at once whatever its age.
    #[test]
    fn a_run_is_steady() {
        // re-arm: 4 s after a stop no run, 5 s after yes
        assert_eq!(
            verdict(false, &Situation { since_stop: Some(4000), ..quiet("roam", 900.0) }),
            Verdict::Stay
        );
        assert_eq!(
            verdict(false, &Situation { since_stop: Some(5000), ..quiet("roam", 900.0) }),
            Verdict::Start("long_leg")
        );
        // a goal that is gone for 300 ms (a hunt goal re-picked) keeps a run of 3 s; gone for 1.5 s ends it
        let gap = |ms| Situation { kind: None, run_ms: 3000, goal_lost_ms: ms, ..quiet("roam", 900.0) };
        assert_eq!(verdict(true, &gap(300)), Verdict::Stay);
        assert_eq!(verdict(true, &gap(1500)), Verdict::Stop("goal"));
        // inside the minimum run nothing but sighting / target / hurt ends it
        let young = |s: Situation| Situation { run_ms: 400, ..s };
        assert_eq!(verdict(true, &young(Situation { kind: None, goal_lost_ms: 9000, ..quiet("roam", 900.0) })), Verdict::Stay);
        assert_eq!(verdict(true, &young(quiet("hunt", 300.0))), Verdict::Stay);
        assert_eq!(
            verdict(true, &young(Situation { contact: Some(("near", 0)), ..quiet("roam", 900.0) })),
            Verdict::Stay
        );
        assert_eq!(
            verdict(true, &young(Situation { contact: Some(("sighting", 0)), ..quiet("roam", 900.0) })),
            Verdict::Stop("sighting")
        );
        assert_eq!(
            verdict(true, &young(Situation { contact: Some(("target", 0)), ..quiet("roam", 900.0) })),
            Verdict::Stop("target")
        );
        assert_eq!(verdict(true, &young(Situation { hurt_ago: Some(0), ..quiet("roam", 900.0) })), Verdict::Stop("hurt"));
        // an enemy streamed at 1200 does not stop a run but forbids a start (START_HEAR_RANGE 1500 > HEAR_RANGE 1000)
        let (start, stop) = (START_HEAR_RANGE, HEAR_RANGE);
        assert!(start.total_cmp(&stop).is_gt());
    }

    fn armed_with_knife() -> Shooter {
        let mut r = RomWeapons::default();
        r.rows.insert(
            5,
            RomWeapon { pellets: Some(1), clip: Some(30), ammo: Some(6), range: Some(5000.0), ..RomWeapon::default() },
        );
        r.rows.insert(0, RomWeapon { pellets: Some(1), range: Some(100.0), ..RomWeapon::default() });
        r.kinds.insert(0, dc_bute::arms::TYPE_MELEE);
        r.kinds.insert(5, 0);
        let mut s = Shooter::new(ShooterConfig {
            rom: Some(Arc::new(r)),
            skill: Some(Skill::new(100)),
            ..ShooterConfig::default()
        });
        s.on_life(0, 1);
        let grant = |slot, weapon, ammo_kind, ammo| WeaponGrant {
            weapon,
            ammo_kind,
            ammo,
            clip: None,
            class_pos: 0,
            slot,
            equip: false,
            parts: [-1; 4],
        };
        s.on_grant(grant(0, 5, 6, 90.0));
        s.on_grant(grant(2, 0, 0, 1000.0));
        s
    }

    fn view(players: Vec<Seen>) -> View {
        View {
            own_pid: Some(0),
            own_team: Some(2),
            own_pos: [0.0, 50.0, 0.0],
            own_dims: [15.0, 50.0, 15.0],
            players,
            time_ms: 0,
            world: None,
            shot_world: None,
            facing: None,
            moving: Default::default(),
            prefer: None,
            mates: Vec::new(),
            rushers: Vec::new(),
            claw: None,
        }
    }

    fn enemy(pos: [f32; 3]) -> Seen {
        Seen {
            pid: 1,
            team: 1,
            obj: 40,
            pos: Some(pos),
            dims: Some([15.0, 50.0, 15.0]),
            silent_ms: 0,
            parked: false,
            pos_known: true,
        }
    }

    /// The knife is drawn with the select pair, the gun comes back with its clip as it was; a near enemy is contact
    /// (and a far one is not); a respawn's own select ends the run without a draw of its own.
    #[test]
    fn the_knife_is_drawn_and_the_gun_comes_back_as_it_was() {
        let mut s = armed_with_knife();
        let v = view(Vec::new());
        s.poll(600, &v);
        assert_eq!(s.held().map(|h| h.slot), Some(0));
        s.held.as_mut().unwrap().clip = 17;
        assert!(s.knife_ready());
        let a = s.draw_knife(1000);
        assert!(a.iter().any(|x| matches!(x, Action::Select(c) if c.slot == 2 && c.weapon_id == 0)));
        assert!(s.knifing() && !s.knife_ready());
        assert_eq!(s.held().map(|h| h.weapon), Some(0));
        assert!(!s.knife_lapsed(true), "the knife is in hand: still on");
        // contact: none far away, a streamed enemy within the hearing range
        assert_eq!(s.contact(1000, &view(vec![enemy([3000.0, 50.0, 0.0])]), HEAR_RANGE), None);
        assert_eq!(s.contact(1000, &view(vec![enemy([800.0, 50.0, 0.0])]), HEAR_RANGE), Some("near"));
        assert_eq!(s.contact(1000, &view(vec![enemy([1200.0, 50.0, 0.0])]), HEAR_RANGE), None);
        assert_eq!(s.contact(1000, &view(vec![enemy([1200.0, 50.0, 0.0])]), START_HEAR_RANGE), Some("near"));
        let a = s.end_knife(1500);
        assert!(a.iter().any(|x| matches!(x, Action::Select(c) if c.slot == 0 && c.weapon_id == 5)));
        assert_eq!(s.held().map(|h| (h.weapon, h.clip)), Some((5, 17)));
        assert!(!s.knifing());
        // a death ends the run without a draw
        s.draw_knife(2000);
        s.on_life(2100, 0);
        assert!(s.knife_lapsed(true) && !s.knifing());
        assert!(s.end_knife(2200).is_empty());
    }
}
