//! Bot groups the lobby runs (docs/BOTS.md "Bots the lobby runs"): their table, the checks of a group, the operator
//! dashboard's JSON (`GET /ops/bots`) and its writes (`POST /ops/bots/group`, `/ops/bots/delete`, `/ops/bots/start`,
//! `/ops/bots/stop`). The processes themselves are botsup.rs's.
//!
//! A write needs a JSON body, an `Origin` equal to the page's own origin and the page's token in `X-Admin-CSRF`: on the
//! loopback admin port `http://<Host>` and the lobby's per-process page token (LG-375's), on the admin web its public
//! origin and the session's token (LG-387, which adminweb.rs checks before as well).
// Provenance: ORIGINAL (DeCombat operator tooling)
// DC-DEFAULT: LG-389 groups and their checks; LG-390 the writes, their guard and the ops events; LG-391 the status

use crate::betaweb::{header, WriteGuard};
use crate::clanweb::Request;
use crate::servers::Entry;
use crate::state::{Core, Shared};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// The groups, and the loadout spec last given to each bot account (so a lobby restart does not hand it out again).
pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS bot_groups (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    prefix    TEXT NOT NULL UNIQUE COLLATE NOCASE,
    count     INTEGER NOT NULL DEFAULT 1,
    server_id INTEGER NOT NULL DEFAULT 1,
    channels  TEXT NOT NULL DEFAULT '',
    room_mode TEXT NOT NULL DEFAULT 'any',
    room_arg  TEXT NOT NULL DEFAULT '',
    skill     TEXT NOT NULL DEFAULT '30-65',
    loadout   TEXT NOT NULL DEFAULT '',
    enabled   INTEGER NOT NULL DEFAULT 0,
    created   INTEGER NOT NULL DEFAULT 0,
    updated   INTEGER NOT NULL DEFAULT 0,
    style     TEXT NOT NULL DEFAULT 'classic'
);
CREATE TABLE IF NOT EXISTS bot_loadouts (
    login TEXT PRIMARY KEY COLLATE NOCASE,
    spec  TEXT NOT NULL DEFAULT '',
    at    INTEGER NOT NULL DEFAULT 0
);
"#;

/// Bots of one group: a room holds up to `room.max_players_cap` (16), one seat stays a person's.
// DC-DEFAULT: OPS-14 (proposed) 15 bots per group (was 7)
pub const MAX_PER_GROUP: u32 = 15;
/// The skill range of a group that names none (as `tools/vps/bots.sh`).
pub const BOT_SKILL_RANGE: &str = "30-65";
/// Longest prefix: the names `<prefix>1..15` stay well inside a character name's 16 units.
pub const MAX_PREFIX: usize = 12;
/// Longest room title part.
pub const MAX_TITLE: usize = 30;
/// Longest loadout spec.
pub const MAX_LOADOUT: usize = 200;

/// Which room the bots of a group take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoomPick {
    /// The first listed room with a person in it (`--room any --filler <prefix>`).
    Any,
    /// The room of that player, and only while they are in it (`--filler =<nick>`).
    Follow(String),
    /// The first listed room with a person whose title holds this text (`--room-title`).
    Title(String),
    /// OPS-34: the bots go to the rooms with a person on every entry and channel of this lobby, up to this many per
    /// room (0: half the room's seats); the group's entry and first channel are where they wait while nobody plays.
    Roam(u32),
}

impl RoomPick {
    pub fn mode(&self) -> &'static str {
        match self {
            RoomPick::Any => "any",
            RoomPick::Follow(_) => "follow",
            RoomPick::Title(_) => "title",
            RoomPick::Roam(_) => "roam",
        }
    }

    pub fn arg(&self) -> String {
        match self {
            RoomPick::Any | RoomPick::Roam(0) => String::new(),
            RoomPick::Follow(s) | RoomPick::Title(s) => s.clone(),
            RoomPick::Roam(n) => n.to_string(),
        }
    }

    fn from_parts(mode: &str, arg: &str) -> Result<RoomPick, String> {
        let arg = arg.trim();
        match mode.trim() {
            "" | "any" => Ok(RoomPick::Any),
            "follow" => {
                if !crate::auth::valid_nick(arg) {
                    return Err(
                        "room: follow needs the player's character name (1..16 characters)".into(),
                    );
                }
                Ok(RoomPick::Follow(arg.to_string()))
            }
            "title" => {
                if arg.is_empty()
                    || arg.chars().count() > MAX_TITLE
                    || arg.chars().any(char::is_control)
                {
                    return Err(format!(
                        "room: title needs a part of the room's title (1..{MAX_TITLE} characters)"
                    ));
                }
                Ok(RoomPick::Title(arg.to_string()))
            }
            "roam" if arg.is_empty() => Ok(RoomPick::Roam(0)),
            "roam" => match arg.parse::<u32>() {
                Ok(n) if (1..=MAX_PER_GROUP).contains(&n) => Ok(RoomPick::Roam(n)),
                _ => Err(format!(
                    "room: roam takes the bots per room, 1..{MAX_PER_GROUP}, or nothing for half the room's seats"
                )),
            },
            other => Err(format!("room: {other:?} is not any, follow, title or roam")),
        }
    }
}

/// LG-452: how a group's bots aim and fight. `Classic` is the bots' behaviour before the option and passes nothing;
/// `Human` passes `--style human` to dc-botclient.
// DC-DEFAULT: LG-452 (proposed; OWNER REQUEST 2026-12-07)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Classic,
    Human,
}

impl Style {
    pub fn as_str(self) -> &'static str {
        match self {
            Style::Classic => "classic",
            Style::Human => "human",
        }
    }

    /// A stored value; anything but `human` reads as classic (a row from before the column is classic).
    fn stored(s: &str) -> Style {
        if s.trim().eq_ignore_ascii_case("human") {
            Style::Human
        } else {
            Style::Classic
        }
    }

    /// The `style` of a write: `classic` or `human` (any ASCII case), nothing else.
    fn from_json(v: &Value) -> Result<Style, String> {
        let bad = || format!("style: {v} is not classic or human");
        match v.as_str().map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("classic") => Ok(Style::Classic),
            Some(s) if s.eq_ignore_ascii_case("human") => Ok(Style::Human),
            _ => Err(bad()),
        }
    }
}

/// One group: `count` bots named `<prefix>1..`, on entry `server_id`, bot `i` on `channels[(i - 1) % len]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub id: i64,
    pub prefix: String,
    pub count: u32,
    pub server_id: u32,
    pub channels: Vec<u32>,
    pub room: RoomPick,
    pub skill: String,
    /// LG-452: `--style human` for `Human`, nothing for `Classic`.
    pub style: Style,
    /// `account loadout` spec given to each bot before its next start (LG-251); "" = leave the kit alone.
    pub loadout: String,
    pub enabled: bool,
}

impl Group {
    /// The bots' names, `<prefix>1..<prefix><count>`.
    pub fn names(&self) -> Vec<String> {
        (1..=self.count)
            .map(|i| format!("{}{i}", self.prefix))
            .collect()
    }

    /// The channel of bot `i` (1-based) of `channels`: round-robin.
    pub fn channel_of(channels: &[u32], i: u32) -> u32 {
        if channels.is_empty() {
            return 0;
        }
        channels[((i.max(1) - 1) as usize) % channels.len()]
    }

    pub fn json(&self) -> Value {
        json!({
            "id": self.id, "prefix": self.prefix, "count": self.count, "server_id": self.server_id,
            "channels": self.channels, "room": self.room.mode(), "room_arg": self.room.arg(),
            "skill": self.skill, "style": self.style.as_str(), "loadout": self.loadout, "enabled": self.enabled,
        })
    }
}

pub(crate) fn channels_text(v: &[u32]) -> String {
    v.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Group> {
    let channels: String = r.get(4)?;
    let mode: String = r.get(5)?;
    let arg: String = r.get(6)?;
    Ok(Group {
        id: r.get(0)?,
        prefix: r.get(1)?,
        count: r.get::<_, i64>(2)?.clamp(0, MAX_PER_GROUP as i64) as u32,
        server_id: r.get::<_, i64>(3)?.max(0) as u32,
        channels: channels
            .split(',')
            .filter_map(|c| c.trim().parse().ok())
            .collect(),
        room: RoomPick::from_parts(&mode, &arg).unwrap_or(RoomPick::Any),
        skill: r.get(7)?,
        style: Style::stored(&r.get::<_, String>(10)?),
        loadout: r.get(8)?,
        enabled: r.get::<_, i64>(9)? != 0,
    })
}

const COLS: &str =
    "id, prefix, count, server_id, channels, room_mode, room_arg, skill, loadout, enabled, style";

/// Every group, by id.
pub fn list(c: &Connection) -> rusqlite::Result<Vec<Group>> {
    let mut q = c.prepare(&format!("SELECT {COLS} FROM bot_groups ORDER BY id"))?;
    let rows = q.query_map([], row)?;
    rows.collect()
}

#[cfg(test)]
pub fn get(c: &Connection, id: i64) -> rusqlite::Result<Option<Group>> {
    c.query_row(
        &format!("SELECT {COLS} FROM bot_groups WHERE id = ?1"),
        [id],
        row,
    )
    .optional()
}

/// Inserts (`id` 0) or updates a group; returns its id.
pub fn save(c: &Connection, g: &Group, now: i64) -> rusqlite::Result<i64> {
    let p = params![
        g.prefix,
        g.count as i64,
        g.server_id as i64,
        channels_text(&g.channels),
        g.room.mode(),
        g.room.arg(),
        g.skill,
        g.loadout,
        g.enabled as i64,
        now,
        g.style.as_str()
    ];
    if g.id == 0 {
        c.execute(
            "INSERT INTO bot_groups (prefix, count, server_id, channels, room_mode, room_arg, skill, loadout, enabled, \
             created, updated, style) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11)",
            p,
        )?;
        Ok(c.last_insert_rowid())
    } else {
        c.execute(
            &format!(
                "UPDATE bot_groups SET prefix = ?1, count = ?2, server_id = ?3, channels = ?4, room_mode = ?5, \
                 room_arg = ?6, skill = ?7, loadout = ?8, enabled = ?9, updated = ?10, style = ?11 WHERE id = {}",
                g.id
            ),
            p,
        )?;
        Ok(g.id)
    }
}

pub fn remove(c: &Connection, id: i64) -> rusqlite::Result<bool> {
    Ok(c.execute("DELETE FROM bot_groups WHERE id = ?1", [id])? > 0)
}

/// The loadout spec last given to `login`'s account ("" = none).
pub fn applied_loadout(c: &Connection, login: &str) -> rusqlite::Result<String> {
    Ok(c.query_row(
        "SELECT spec FROM bot_loadouts WHERE login = ?1",
        [login],
        |r| r.get(0),
    )
    .optional()?
    .unwrap_or_default())
}

/// The draw rule of a random kit's guns (LG-453). A new value makes every bot account whose loadout spec draws guns
/// (`random`) draw again once, at its next check: what an older rule gave (a specialist's item) is replaced.
// LG-454: `gp-classes-wear-2`, the random kit wears GP gear too
pub const RANDOM_DRAW: &str = "gp-classes-wear-2";

/// What `bot_loadouts` records for a spec: the spec itself, with ` @<RANDOM_DRAW>` after a spec that draws guns
/// (`random`; `8:random` alone draws only a vest). A spec recorded under an older draw rule, or before it had one,
/// differs and is given again.
// DC-DEFAULT: LG-453 (proposed)
pub fn applied_key(spec: &str) -> String {
    let draws = spec
        .split(',')
        .any(|p| p.trim().eq_ignore_ascii_case("random") || p.trim().eq_ignore_ascii_case("wear"));
    if draws {
        format!("{spec} @{RANDOM_DRAW}")
    } else {
        spec.to_string()
    }
}

pub fn set_applied_loadout(
    c: &Connection,
    login: &str,
    spec: &str,
    now: i64,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO bot_loadouts (login, spec, at) VALUES (?1, ?2, ?3) \
         ON CONFLICT(login) DO UPDATE SET spec = excluded.spec, at = excluded.at",
        params![login, spec, now],
    )?;
    Ok(())
}

/// The skill text of a group: a level 0..100, a range `lo-hi`, or `off` (dc-botclient `--skill`).
fn clean_skill(s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(BOT_SKILL_RANGE.to_string());
    }
    if s.eq_ignore_ascii_case("off") {
        return Ok("off".into());
    }
    let level = |t: &str| {
        let t = t.trim();
        (!t.is_empty() && t.len() <= 3 && t.bytes().all(|b| b.is_ascii_digit()))
            .then(|| t.parse::<u32>().ok())
            .flatten()
            .filter(|v| *v <= 100)
    };
    let bad = || format!("skill: {s:?} is not a level 0..100, a range like 30-65, or off");
    match s.split_once('-') {
        Some((lo, hi)) => match (level(lo), level(hi)) {
            (Some(lo), Some(hi)) if lo <= hi => Ok(format!("{lo}-{hi}")),
            _ => Err(bad()),
        },
        None => level(s).map(|v| v.to_string()).ok_or_else(bad),
    }
}

/// A loadout spec as `account loadout` takes it (`<slot>:<item>[+<option>],...`, bare item numbers, or `random`);
/// whether the items exist is known only when it is given to an account (the bot's status shows the answer).
/// LG-438: `random` may stand beside other entries (the random guns, then the entries), and the vest slot takes
/// `8:random` (a random vest of the ROM).
// DC-DEFAULT: LG-438 (proposed)
pub(crate) fn clean_loadout(s: &str) -> Result<String, String> {
    let bad = || {
        "loadout: random, or <slot>:<item>[+<option>],... (for example 0:27; 8:random for a random vest)".to_string()
    };
    let s = s.trim();
    if s.len() > MAX_LOADOUT {
        return Err(bad());
    }
    let mut parts = Vec::new();
    for p in s
        .split(',')
        .map(|p| p.replace(' ', ""))
        .filter(|p| !p.is_empty())
    {
        let random_vest = p
            .split_once(':')
            .is_some_and(|(sl, v)| sl == "8" && v.eq_ignore_ascii_case("random"));
        if p.eq_ignore_ascii_case("random") {
            parts.push("random".to_string());
        } else if random_vest {
            parts.push(format!("{}:random", crate::rom::SLOT_VEST));
        } else if p
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b':' | b'+'))
        {
            parts.push(p);
        } else {
            return Err(bad());
        }
    }
    Ok(parts.join(","))
}

fn clean_prefix(s: &str) -> Result<String, String> {
    let s = s.trim();
    let b = s.as_bytes();
    let ok = (2..=MAX_PREFIX).contains(&b.len())
        && b[0].is_ascii_alphabetic()
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
        && !b[b.len() - 1].is_ascii_digit();
    if !ok {
        return Err(format!(
            "prefix: 2..{MAX_PREFIX} letters, digits or _, starting with a letter and not ending in a digit"
        ));
    }
    if s.to_ascii_lowercase()
        .starts_with(&dc_wire::loginmods::POOL_NICK_PREFIX.to_ascii_lowercase())
    {
        return Err(format!(
            "prefix: {} names are the bot pool's",
            dc_wire::loginmods::POOL_NICK_PREFIX
        ));
    }
    Ok(s.to_string())
}

/// The group a write's JSON describes (`id` 0 = a new one), checked against the server list.
pub fn parse(m: &Map<String, Value>, entries: &[Entry]) -> Result<Group, String> {
    let text = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let int = |k: &str| m.get(k).and_then(Value::as_i64);
    let prefix = clean_prefix(&text("prefix"))?;
    let count = int("count").unwrap_or(0);
    if !(1..=MAX_PER_GROUP as i64).contains(&count) {
        return Err(format!(
            "count: 1..{MAX_PER_GROUP} bots (a room holds up to 16)"
        ));
    }
    let server_id = int("server_id").unwrap_or(0);
    let Some(entry) = entries.iter().find(|e| i64::from(e.id) == server_id) else {
        let known = entries
            .iter()
            .map(|e| format!("{} {}", e.id, e.name))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "server_id: {server_id} is not an entry of the server list ({known})"
        ));
    };
    let mut channels = Vec::new();
    for v in m
        .get("channels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(ch) = v
            .as_u64()
            .filter(|c| *c <= u64::from(u32::MAX))
            .map(|c| c as u32)
        else {
            return Err("channels: a list of channel numbers".into());
        };
        if !entry.owns(ch) {
            return Err(format!(
                "channels: {ch} is not a channel of {} (channels {}..{})",
                entry.name,
                entry.first,
                entry.first + entry.channels.max(1) - 1
            ));
        }
        if !channels.contains(&ch) {
            channels.push(ch);
        }
    }
    if channels.is_empty() {
        return Err("channels: pick at least one channel".into());
    }
    let id = int("id").unwrap_or(0).max(0);
    let enabled = m.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    Ok(Group {
        id,
        prefix,
        count: count as u32,
        server_id: entry.id,
        channels,
        room: RoomPick::from_parts(&text("room"), &text("room_arg"))?,
        skill: clean_skill(&text("skill"))?,
        // LG-452: a body without `style` (an older client) is classic; `write` keeps an edited group's own style
        style: match m.get("style").filter(|v| !v.is_null()) {
            Some(v) => Style::from_json(v)?,
            None => Style::Classic,
        },
        loadout: clean_loadout(&text("loadout"))?,
        enabled,
    })
}

/// The checks across groups: one prefix per group, and the bots of all enabled groups within `max_total`.
pub fn check_against(g: &Group, all: &[Group], max_total: u32) -> Result<(), String> {
    let others = all.iter().filter(|o| o.id != g.id);
    if let Some(o) = others
        .clone()
        .find(|o| o.prefix.eq_ignore_ascii_case(&g.prefix))
    {
        return Err(format!("prefix: group {} already uses {}", o.id, o.prefix));
    }
    let total: u32 = others.filter(|o| o.enabled).map(|o| o.count).sum::<u32>()
        + if g.enabled { g.count } else { 0 };
    if total > max_total {
        return Err(format!(
            "that makes {total} bots running; this lobby runs at most {max_total} (bots.managed_max_total)"
        ));
    }
    Ok(())
}

/// The channels a stored group can use today (the server list may have changed since it was saved), or why none.
pub fn usable_channels(g: &Group, entries: &[Entry]) -> Result<Vec<u32>, String> {
    let Some(e) = entries.iter().find(|e| e.id == g.server_id) else {
        return Err(format!(
            "server entry {} is not in the server list any more",
            g.server_id
        ));
    };
    let ch: Vec<u32> = g.channels.iter().copied().filter(|c| e.owns(*c)).collect();
    if ch.is_empty() {
        return Err(format!(
            "none of channels {} belongs to {} any more",
            channels_text(&g.channels),
            e.name
        ));
    }
    Ok(ch)
}

// ------------------------------------------------------------------------------------------------- following a player

/// OPS-15: the least time between two moves of a following group, so a player hopping channels does not restart its
/// bots on every hop (a move restarts each bot, 2 s apart).
// DC-DEFAULT: OPS-15 (proposed) 10 s between two moves of a group
pub const FOLLOW_MOVE_GAP: std::time::Duration = std::time::Duration::from_secs(10);

/// Where a followed player is, as this lobby sees it (it knows its own sessions only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// No character of that name on this lobby.
    Unknown,
    /// A character of this lobby, not logged in to it.
    Offline,
    /// Logged in, on no channel yet (the server or channel list).
    NoChannel,
    /// In the clan lobby: bots do not go there.
    Clan,
    /// On `channel` of entry `entry`, in room `room` of that channel (None: on the room list).
    Channel {
        entry: u32,
        channel: u32,
        room: Option<SeenRoom>,
    },
}

/// The followed player's room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeenRoom {
    pub no: u32,
    /// The room has a password: the bots know none, so they do not join it.
    pub locked: bool,
}

/// The entry and channels a group's bots sit on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    pub entry: u32,
    pub channels: Vec<u32>,
}

/// Where player `nick` is on this lobby.
pub fn place_of_player(st: &Core, entries: &[Entry], nick: &str) -> Place {
    let Some(c) = crate::db::character_by_nick(&st.db, nick, st.rules.names_case_insensitive)
        .ok()
        .flatten()
    else {
        return Place::Unknown;
    };
    let Some(s) = st
        .sessions
        .values()
        .find(|s| s.account == Some(c.user_no) && s.in_lobby && !s.closing)
    else {
        return Place::Offline;
    };
    let Some(ch) = s.channel else {
        return Place::NoChannel;
    };
    if crate::clan::is_clan_channel(ch) {
        return Place::Clan;
    }
    let Some(e) = entries.iter().find(|e| e.owns(ch)) else {
        return Place::NoChannel;
    };
    let room = s.room.and_then(|k| st.rooms.get(&k)).map(|r| SeenRoom {
        no: r.key.no,
        locked: !r.password.is_empty(),
    });
    Place::Channel {
        entry: e.id,
        channel: ch,
        room,
    }
}

/// OPS-15: where a following group sits next, or None to stay: the player's channel (all bots on it) when the player
/// is on a channel of this lobby's entries and the group's last move is `FOLLOW_MOVE_GAP` old; anywhere else (offline,
/// on no channel, in the clan lobby, unknown here) the bots stay where they are.
pub fn follow_step(
    current: &Spot,
    moved: Option<std::time::Instant>,
    place: &Place,
    now: std::time::Instant,
) -> Option<Spot> {
    let Place::Channel { entry, channel, .. } = place else {
        return None;
    };
    let next = Spot {
        entry: *entry,
        channels: vec![*channel],
    };
    if next == *current || moved.is_some_and(|t| now < t + FOLLOW_MOVE_GAP) {
        return None;
    }
    Some(next)
}

/// One following group's steering: its configured spot, where its bots sit now and when they last moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Steer {
    pub home: Spot,
    pub now: Spot,
    pub moved: Option<std::time::Instant>,
}

impl Steer {
    pub fn new(home: Spot) -> Steer {
        Steer {
            now: home.clone(),
            home,
            moved: None,
        }
    }

    /// Takes the player's place seen at `at`; true when the bots move.
    pub fn step(&mut self, place: &Place, at: std::time::Instant) -> bool {
        match follow_step(&self.now, self.moved, place, at) {
            Some(s) => {
                self.now = s;
                self.moved = Some(at);
                true
            }
            None => false,
        }
    }
}

/// OPS-15: the status line of a group following `nick`: `(level, text)`, level `ok`, `wait` or `warn`. `others` are
/// the server list's entries of other lobbies: this lobby cannot see their players.
pub fn follow_text(
    nick: &str,
    place: &Place,
    entries: &[Entry],
    others: &[String],
) -> (&'static str, String) {
    let elsewhere = if others.is_empty() {
        " A group follows within its own lobby only.".to_string()
    } else {
        format!(
            " A group follows within its own lobby only: this lobby cannot see who plays on {} (another lobby); to follow \
             a player there, make the group in that instance's Bots tab.",
            others.join(", ")
        )
    };
    let name = |id: u32| {
        entries
            .iter()
            .find(|e| e.id == id)
            .map_or_else(|| format!("entry {id}"), |e| e.name.clone())
    };
    match place {
        Place::Unknown => (
            "warn",
            format!("{nick} is not a player of this lobby (no character of that name here).{elsewhere}"),
        ),
        Place::Offline => (
            "wait",
            format!(
                "Waiting for {nick}: not online on this lobby; the bots stay where they are.{elsewhere}"
            ),
        ),
        Place::NoChannel => (
            "wait",
            format!("Waiting for {nick} to pick a channel; the bots stay where they are."),
        ),
        Place::Clan => (
            "wait",
            format!("{nick} is in the clan lobby: the bots do not go there and stay where they are."),
        ),
        Place::Channel {
            entry,
            channel,
            room: None,
        } => (
            "ok",
            format!(
                "{nick} is on {} channel {channel}, in no room: the bots wait on that channel.",
                name(*entry)
            ),
        ),
        Place::Channel {
            entry,
            channel,
            room: Some(r),
        } if r.locked => (
            "warn",
            format!(
                "{nick} is in room {channel}-{} on {} channel {channel}, which has a password: the bots do not join \
                 it and wait on that channel.",
                r.no,
                name(*entry)
            ),
        ),
        Place::Channel {
            entry,
            channel,
            room: Some(r),
        } => (
            "ok",
            format!(
                "{nick} is in room {channel}-{} on {} channel {channel}: the bots join it while it has a free seat.",
                r.no,
                name(*entry)
            ),
        ),
    }
}

// ------------------------------------------------------------------------------------------------- roaming

/// OPS-34: how often the supervisor decides again where a roaming group's bots go.
// DC-DEFAULT: OPS-34 (proposed; OWNER REQUEST 2026-12-07 "bots started by the admin tool can freely move between
// servers and channels, filling whichever rooms become available")
pub const ROAM_PLAN_EVERY: std::time::Duration = std::time::Duration::from_secs(3);
/// OPS-34: the most bots of one group that move in one round (each move restarts a bot), so a burst of room changes
/// does not restart the whole group at once.
pub const ROAM_MOVES_PER_ROUND: usize = 2;
/// OPS-34: the time a bot has to be seen in the room it was sent to; then that room is barred to it for `ROAM_BAR`.
pub const ROAM_JOIN_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
/// OPS-34: how long a room that sent a bot away (a seat for a person, a refused join, its weapon limit) is not
/// offered to that bot again.
pub const ROAM_BAR: std::time::Duration = std::time::Duration::from_secs(120);

/// Where one roaming bot goes: into room `no` of `channel`, or onto `channel` in no room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RoamAt {
    Room { entry: u32, channel: u32, no: u32 },
    Wait { entry: u32, channel: u32 },
}

impl RoamAt {
    pub fn entry(&self) -> u32 {
        match *self {
            RoamAt::Room { entry, .. } | RoamAt::Wait { entry, .. } => entry,
        }
    }

    pub fn channel(&self) -> u32 {
        match *self {
            RoamAt::Room { channel, .. } | RoamAt::Wait { channel, .. } => channel,
        }
    }
}

/// A room of this lobby as a roaming group sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoamRoom {
    pub entry: u32,
    pub channel: u32,
    pub no: u32,
    pub title: String,
    /// Members who are people (bots of any group, pool seats and declared bots do not count).
    pub people: u32,
    pub members: u32,
    pub max_players: u32,
    /// It has a password (the bots know none).
    pub locked: bool,
    /// This group's bots in it.
    pub here: Vec<String>,
    /// This group's bots whose equipped weapons fail its weapon limit.
    pub refuses: Vec<String>,
}

impl RoamRoom {
    pub fn at(&self) -> RoamAt {
        RoamAt::Room {
            entry: self.entry,
            channel: self.channel,
            no: self.no,
        }
    }

    /// The most bots of one group in this room: the group's per-room number, else half the seats.
    pub fn share(&self, per_room: u32) -> u32 {
        if per_room > 0 {
            per_room
        } else {
            self.max_players / 2
        }
    }
}

/// What a roaming group's round looks at: the rooms of every entry of this lobby (in entry, channel, room order), the
/// people on each channel, the group's home (its entry and first channel) and the entries' names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoamView {
    pub rooms: Vec<RoamRoom>,
    pub people_on: BTreeMap<(u32, u32), u32>,
    pub home: (u32, u32),
    pub entry_names: BTreeMap<u32, String>,
}

impl RoamView {
    fn entry_name(&self, id: u32) -> String {
        self.entry_names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("entry {id}"))
    }

    /// Where a bot without a room waits: the channel with the most people, else the group's home.
    pub fn wait_spot(&self) -> RoamAt {
        let busiest = self
            .people_on
            .iter()
            .filter(|(_, n)| **n > 0)
            .max_by_key(|((e, c), n)| (**n, std::cmp::Reverse((*e, *c))))
            .map(|(k, _)| *k);
        let (entry, channel) = busiest.unwrap_or(self.home);
        RoamAt::Wait { entry, channel }
    }

    /// The dashboard's line for a bot at `at`.
    pub fn text(&self, at: RoamAt, seated: bool) -> String {
        match at {
            RoamAt::Room { entry, channel, no } => {
                let title = self
                    .rooms
                    .iter()
                    .find(|r| r.at() == at)
                    .map_or_else(String::new, |r| r.title.clone());
                format!(
                    "roaming: room \"{title}\" ({channel}-{no}) on {} / channel {channel}{}",
                    self.entry_name(entry),
                    if seated { "" } else { ", on its way" }
                )
            }
            RoamAt::Wait { entry, channel } => format!(
                "waiting: {} (on {} / channel {channel})",
                if self.rooms.iter().any(|r| r.people > 0 && !r.locked) {
                    "every room with a player is full or has its share of bots"
                } else {
                    "no room with a player"
                },
                self.entry_name(entry)
            ),
        }
    }
}

/// One roaming bot's place and its history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoamBot {
    pub at: RoamAt,
    /// When it was sent there.
    pub since: std::time::Instant,
    /// It was seen in its room since it was sent there.
    pub seated: bool,
    /// Rooms not offered to it again before the time.
    pub barred: Vec<(RoamAt, std::time::Instant)>,
    /// The dashboard's line.
    pub text: String,
}

/// OPS-34: the places of one roaming group's bots, kept by the supervisor thread between its rounds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Roam {
    pub bots: BTreeMap<String, RoamBot>,
}

impl Roam {
    /// One round over `view` for the bots `names` with `per_room` bots per room (0: half its seats). `taken` holds the
    /// seats the groups planned before this one sent bots to and that are not in yet; this group's are added. A bot
    /// stays in its room while a person is in it; it moves when no person is left, when the room sent it away (a seat
    /// for a person, a refused join, its weapon limit, a password) or when the room has more than its share; free
    /// bots go to the room with the fewest of the group's bots per seat not held by a person, never taking its last
    /// free seat, else wait on the channel with the most people; then, while it spreads them better, a bot of the
    /// fullest room goes to the emptiest one. At most `ROAM_MOVES_PER_ROUND` running bots move; a new bot's first
    /// place is no move. Returns a log line per move.
    pub fn step(
        &mut self,
        per_room: u32,
        names: &[String],
        view: &RoamView,
        taken: &mut BTreeMap<RoamAt, u32>,
        now: std::time::Instant,
    ) -> Vec<String> {
        let wait = view.wait_spot();
        self.bots.retain(|n, _| names.contains(n));
        let mut fresh = std::collections::BTreeSet::new();
        for n in names {
            if !self.bots.contains_key(n) {
                fresh.insert(n.clone());
                self.bots.insert(
                    n.clone(),
                    RoamBot {
                        at: wait,
                        since: now,
                        seated: false,
                        barred: Vec::new(),
                        text: String::new(),
                    },
                );
            }
        }
        let room = |at: RoamAt| view.rooms.iter().find(|r| r.at() == at);
        // 1. who stays, who must go (and why)
        let mut kept: BTreeMap<RoamAt, Vec<String>> = BTreeMap::new();
        let mut leave: BTreeMap<String, &'static str> = BTreeMap::new();
        for (n, b) in self.bots.iter_mut() {
            b.barred.retain(|(_, until)| now < *until);
            if fresh.contains(n) {
                continue;
            }
            let RoamAt::Room { .. } = b.at else { continue };
            let bar = |b: &mut RoamBot| b.barred.push((b.at, now + ROAM_BAR));
            let why = match room(b.at) {
                None => Some("its room closed"),
                Some(r) if r.people == 0 => Some("no player left in its room"),
                Some(r) if r.locked => Some("its room has a password"),
                Some(r) if r.refuses.contains(n) => {
                    bar(b);
                    Some("its kit fails the room's weapon limit")
                }
                Some(r) if r.here.contains(n) => {
                    b.seated = true;
                    None
                }
                Some(_) if b.seated => {
                    bar(b);
                    Some("the room sent it away")
                }
                Some(_) if now >= b.since + ROAM_JOIN_WAIT => {
                    bar(b);
                    Some("it did not get into its room")
                }
                Some(_) => None,
            };
            match why {
                Some(w) => {
                    leave.insert(n.clone(), w);
                }
                None => kept.entry(b.at).or_default().push(n.clone()),
            }
        }
        // 2. a room over its share gives up its last bots (one on its way before one seated)
        for (at, bots) in kept.iter_mut() {
            let share = room(*at).map_or(0, |r| r.share(per_room)) as usize;
            if bots.len() > share {
                bots.sort_by_key(|n| (self.bots[n].seated, std::cmp::Reverse(n.clone())));
                for n in bots.drain(..bots.len() - share) {
                    leave.insert(n, "its room has more than its share of bots");
                }
            }
        }
        let mut assigned: BTreeMap<RoamAt, u32> =
            kept.iter().map(|(at, v)| (*at, v.len() as u32)).collect();
        let mut pending: BTreeMap<RoamAt, u32> = BTreeMap::new();
        for (at, v) in &kept {
            let r = room(*at);
            let n = v
                .iter()
                .filter(|n| !r.is_some_and(|r| r.here.contains(n)))
                .count() as u32;
            pending.insert(*at, n);
        }
        // 3. the free bots: those that must leave first, then the waiting and the new ones
        let mut order: Vec<String> = leave.keys().cloned().collect();
        order.extend(
            self.bots
                .iter()
                .filter(|(n, b)| {
                    !leave.contains_key(*n)
                        && (fresh.contains(*n) || matches!(b.at, RoamAt::Wait { .. }))
                })
                .map(|(n, _)| n.clone()),
        );
        let mut moves = 0usize;
        let mut lines = Vec::new();
        for n in order {
            let b = self.bots.get_mut(&n).expect("listed");
            let left = |r: &RoamRoom| {
                let at = r.at();
                let mine = assigned.get(&at).copied().unwrap_or(0);
                let coming =
                    pending.get(&at).copied().unwrap_or(0) + taken.get(&at).copied().unwrap_or(0);
                let seats = r
                    .max_players
                    .saturating_sub(r.members)
                    .saturating_sub(1)
                    .saturating_sub(coming);
                r.share(per_room).saturating_sub(mine).min(seats)
            };
            let pick = view
                .rooms
                .iter()
                .filter(|r| r.people > 0 && !r.locked && !r.refuses.contains(&n))
                .filter(|r| !b.barred.iter().any(|(at, _)| *at == r.at()))
                .filter(|r| left(r) > 0)
                .min_by_key(|r| {
                    let mine = assigned.get(&r.at()).copied().unwrap_or(0);
                    (
                        mine * 1000 / r.max_players.saturating_sub(r.people).max(1),
                        r.at(),
                    )
                })
                .map(RoamRoom::at);
            let to = match (pick, b.at) {
                (Some(at), _) => at,
                // a waiting bot stays where it waits unless nobody is on that channel and somebody is elsewhere
                (None, RoamAt::Wait { entry, channel })
                    if !fresh.contains(&n)
                        && (view.people_on.get(&(entry, channel)).copied().unwrap_or(0) > 0
                            || !view.people_on.values().any(|p| *p > 0)) =>
                {
                    b.at
                }
                (None, _) => wait,
            };
            let why = leave.get(&n).copied();
            if to == b.at && !fresh.contains(&n) {
                b.text = view.text(b.at, b.seated);
                continue;
            }
            if !fresh.contains(&n) {
                if moves >= ROAM_MOVES_PER_ROUND {
                    b.text = format!(
                        "{}; moves when the group's next move is due",
                        why.unwrap_or("a room wants it")
                    );
                    continue;
                }
                moves += 1;
            }
            b.at = to;
            b.since = now;
            b.seated = false;
            b.text = view.text(to, false);
            if let RoamAt::Room { .. } = to {
                *assigned.entry(to).or_default() += 1;
                *pending.entry(to).or_default() += 1;
            }
            let place = match to {
                RoamAt::Room { entry, channel, no } => format!(
                    "room {channel}-{no} on {} channel {channel}",
                    view.entry_name(entry)
                ),
                RoamAt::Wait { entry, channel } => {
                    format!("wait on {} channel {channel}", view.entry_name(entry))
                }
            };
            lines.push(match why {
                Some(w) => format!("{n} to {place} ({w})"),
                None if fresh.contains(&n) => format!("{n} starts: {place}"),
                None => format!("{n} to {place}"),
            });
        }
        // 4. spreading: while a move leaves the group's bots better spread (the room left has more of them per seat not
        // held by a person than the room gone to has after the move), a bot of the fullest room goes to the emptiest
        // room with room for it; so a room opened while every bot sits elsewhere still gets its part
        let free_seats = |r: &RoamRoom| u64::from(r.max_players.saturating_sub(r.people).max(1));
        while moves < ROAM_MOVES_PER_ROUND {
            let count = |at: RoamAt| u64::from(assigned.get(&at).copied().unwrap_or(0));
            let mut best: Option<(String, RoamAt, RoamAt, u64, u64)> = None;
            for (from, v) in &kept {
                let Some(a) = room(*from) else { continue };
                let (na, sa) = (count(*from), free_seats(a));
                for b in view
                    .rooms
                    .iter()
                    .filter(|r| r.at() != *from && r.people > 0 && !r.locked)
                {
                    let at = b.at();
                    let coming = pending.get(&at).copied().unwrap_or(0)
                        + taken.get(&at).copied().unwrap_or(0);
                    let seats = b
                        .max_players
                        .saturating_sub(b.members)
                        .saturating_sub(1)
                        .saturating_sub(coming);
                    let (nb, sb) = (count(at), free_seats(b));
                    if seats == 0 || u64::from(b.share(per_room)) <= nb || na * sb <= (nb + 1) * sa
                    {
                        continue;
                    }
                    let Some(n) = v.iter().rev().find(|n| {
                        !b.refuses.contains(*n)
                            && !self.bots[*n].barred.iter().any(|(x, _)| *x == at)
                    }) else {
                        continue;
                    };
                    // the largest gap first
                    let better = best
                        .as_ref()
                        .is_none_or(|(_, _, _, x, y)| na * sb * y > x * (nb + 1) * sa);
                    if better {
                        best = Some((n.clone(), *from, at, na * sb, (nb + 1) * sa));
                    }
                }
            }
            let Some((n, from, to, _, _)) = best else {
                break;
            };
            moves += 1;
            kept.get_mut(&from).expect("listed").retain(|x| *x != n);
            *assigned.entry(from).or_default() -= 1;
            let b = self.bots.get_mut(&n).expect("listed");
            if !b.seated {
                *pending.entry(from).or_default() -= 1;
            }
            *assigned.entry(to).or_default() += 1;
            *pending.entry(to).or_default() += 1;
            b.at = to;
            b.since = now;
            b.seated = false;
            b.text = view.text(to, false);
            if let RoamAt::Room { entry, channel, no } = to {
                lines.push(format!(
                    "{n} to room {channel}-{no} on {} channel {channel} (spreading: its room has more of the group's \
                     bots per seat)",
                    view.entry_name(entry)
                ));
            }
        }
        // the kept bots' lines
        for v in kept.values() {
            for n in v {
                let b = self.bots.get_mut(n).expect("listed");
                b.text = view.text(b.at, b.seated);
            }
        }
        for (at, n) in pending {
            if n > 0 {
                *taken.entry(at).or_default() += n;
            }
        }
        lines
    }
}

/// OPS-34: the rooms and channels of this lobby's entries as roaming group bots `names` see them (clan channels and
/// other lobbies' entries are out of reach); `home` is the group's entry and first channel.
pub fn roam_view(st: &Core, entries: &[Entry], names: &[String], home: (u32, u32)) -> RoamView {
    let mut human: std::collections::HashMap<u32, bool> = std::collections::HashMap::new();
    let mut is_human = |a: u32| {
        *human
            .entry(a)
            .or_insert_with(|| crate::lifecycle::is_human(st, a))
    };
    let mut mine: BTreeMap<u32, String> = BTreeMap::new();
    for n in names {
        let acc: Option<i64> = st
            .db
            .query_row(
                "SELECT user_no FROM accounts WHERE login = ?1",
                [n.to_ascii_lowercase()],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        if let Some(a) = acc {
            mine.insert(a as u32, n.clone());
        }
    }
    let entry_of = |ch: u32| {
        (!crate::clan::is_clan_channel(ch))
            .then(|| entries.iter().find(|e| e.owns(ch)).map(|e| e.id))
            .flatten()
    };
    let mut people_on = BTreeMap::new();
    for e in entries {
        for ch in e.channel_ids() {
            people_on.insert((e.id, ch), 0u32);
        }
    }
    for s in st.sessions.values().filter(|s| s.in_lobby && !s.closing) {
        let (Some(a), Some(ch)) = (s.account, s.channel) else {
            continue;
        };
        if let Some(e) = entry_of(ch) {
            if is_human(a) {
                *people_on.entry((e, ch)).or_default() += 1;
            }
        }
    }
    let mut rooms = Vec::new();
    for r in st.rooms.values() {
        let Some(entry) = entry_of(r.key.channel) else {
            continue;
        };
        let mut room = RoamRoom {
            entry,
            channel: r.key.channel,
            no: r.key.no,
            title: r.title.clone(),
            members: r.members.len() as u32,
            max_players: r.max_players,
            locked: !r.password.is_empty(),
            ..RoamRoom::default()
        };
        for m in &r.members {
            if let Some(n) = mine.get(&m.account) {
                room.here.push(n.clone());
            } else if is_human(m.account) {
                room.people += 1;
            }
        }
        if r.weapon_limit != 0 {
            room.refuses = mine
                .iter()
                .filter(|(a, _)| !crate::room::arms_ok(st, r.key, **a))
                .map(|(_, n)| n.clone())
                .collect();
        }
        rooms.push(room);
    }
    rooms.sort_by_key(|r| r.at());
    RoamView {
        rooms,
        people_on,
        home,
        entry_names: entries.iter().map(|e| (e.id, e.name.clone())).collect(),
    }
}

/// OPS-34: the card's line of a roaming group.
pub fn roam_text(per_room: u32, entries: &[Entry], others: &[String]) -> String {
    let names = entries
        .iter()
        .map(|e| e.name.clone())
        .collect::<Vec<_>>()
        .join(", ");
    let share = if per_room == 0 {
        "half a room's seats".to_string()
    } else {
        format!("{per_room} bot{}", if per_room == 1 { "" } else { "s" })
    };
    let mut t = format!(
        "Roams every channel of {names}: rooms with a person, no password and a free seat left, up to {share} per room.          With no such room the bots wait on the channel with the most people, else on the group's entry and first channel."
    );
    if !others.is_empty() {
        t.push_str(&format!(
            " {} belong{} to another lobby: out of this group's reach (make a group in that instance's Bots tab).",
            others.join(", "),
            if others.len() == 1 { "s" } else { "" }
        ));
    }
    t
}

// ------------------------------------------------------------------------------------------------- HTTP

type Reply = (u16, &'static str, String);

fn jerr(status: u16, msg: &str) -> Reply {
    (
        status,
        crate::opsweb::JSON,
        json!({"ok": false, "message": msg}).to_string(),
    )
}

fn jok(v: Value) -> Reply {
    (200, crate::opsweb::JSON, v.to_string())
}

/// True for the paths of the dashboard's Bots tab.
pub fn admin_handles(path: &str) -> bool {
    let p = path.trim_end_matches('/');
    p == "/ops/bots" || p.starts_with("/ops/bots/")
}

/// LG-390: a JSON body, the page's own `Origin`, the page's token in `X-Admin-CSRF`.
fn post_guard(head: &str, origin: &str, csrf: &str) -> Result<(), Reply> {
    let ct = header(head, "content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ct.starts_with("application/json") {
        return Err(jerr(415, "send application/json"));
    }
    if !header(head, "origin").is_some_and(|o| !origin.is_empty() && o.eq_ignore_ascii_case(origin))
    {
        return Err(jerr(
            403,
            "the request does not come from the dashboard (Origin)",
        ));
    }
    let tok = header(head, "x-admin-csrf").unwrap_or("");
    if csrf.is_empty() || !crate::hosts::token_eq(tok, csrf) {
        return Err(jerr(403, "missing or wrong page token: reload the page"));
    }
    Ok(())
}

/// One request under `/ops/bots` (the caller checked loopback, Host and the admin token, or the admin web session).
pub fn admin(
    shared: &Shared,
    req: &Request,
    head: &str,
    body: &[u8],
    guard: Option<&WriteGuard>,
) -> Reply {
    let path = req.path.trim_end_matches('/');
    match (req.method.as_str(), path) {
        ("GET", "/ops/bots") => jok(status_json(shared)),
        ("POST", "/ops/bots/group" | "/ops/bots/delete" | "/ops/bots/start" | "/ops/bots/stop") => {
            let mut g = crate::net::lock(shared);
            let st = &mut *g;
            let host = header(head, "host").unwrap_or("");
            let (origin, csrf) = match guard {
                Some(w) => (w.origin.clone(), w.csrf.clone()),
                None if host.is_empty() => {
                    return jerr(403, "the request does not come from the dashboard (Origin)")
                }
                None => (format!("http://{host}"), st.beta.csrf(&mut st.keys)),
            };
            if let Err(r) = post_guard(head, &origin, &csrf) {
                return r;
            }
            let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(body) else {
                return jerr(400, "send a JSON object");
            };
            write(st, path, &m, crate::clock::unix_now())
        }
        (
            _,
            "/ops/bots" | "/ops/bots/group" | "/ops/bots/delete" | "/ops/bots/start"
            | "/ops/bots/stop",
        ) => jerr(405, "method not allowed"),
        _ => jerr(404, "not found"),
    }
}

fn ops_event(st: &Core, detail: &str) {
    crate::opsmon::event(st, 0, "bots", detail);
    st.note(&format!("bots: {detail}"));
}

fn describe(g: &Group) -> String {
    let room = match &g.room {
        RoomPick::Any => "any room with a person".to_string(),
        RoomPick::Follow(n) => format!("following {n}"),
        RoomPick::Title(t) => format!("rooms titled *{t}*"),
        RoomPick::Roam(0) => "roaming, up to half a room's seats per room".to_string(),
        RoomPick::Roam(n) => format!("roaming, up to {n} per room"),
    };
    format!(
        "{} x{} on entry {} channels {}, {room}, skill {}{}{}{}",
        g.prefix,
        g.count,
        g.server_id,
        channels_text(&g.channels),
        g.skill,
        match g.style {
            Style::Classic => "",
            Style::Human => ", style human",
        },
        if g.loadout.is_empty() {
            String::new()
        } else {
            format!(", loadout {}", g.loadout)
        },
        if g.enabled { ", running" } else { ", stopped" }
    )
}

/// The write of `path` with body `m`, under the lobby's lock.
pub fn write(st: &mut Core, path: &str, m: &Map<String, Value>, now: i64) -> Reply {
    let max_total = st.opts.bots_max_total;
    let managed = st.opts.bots_managed;
    let all = match list(&st.db) {
        Ok(v) => v,
        Err(e) => return jerr(500, &format!("db: {e}")),
    };
    let off = if managed {
        ""
    } else {
        " (bots.managed is off on this lobby: nothing runs until it is on)"
    };
    if path == "/ops/bots/group" {
        let entries = crate::servers::entries(st);
        let mut g = match parse(m, &entries) {
            Ok(g) => g,
            Err(e) => return jerr(400, &e),
        };
        if g.id != 0 {
            let Some(old) = all.iter().find(|o| o.id == g.id) else {
                return jerr(404, &format!("no bot group {}", g.id));
            };
            // an edit that does not say keeps the group running or stopped
            if !m.contains_key("enabled") {
                g.enabled = old.enabled;
            }
            // LG-452: nor one that does not name a style (a client from before the option) its style
            if m.get("style").is_none_or(Value::is_null) {
                g.style = old.style;
            }
        }
        if let Err(e) = check_against(&g, &all, max_total) {
            return jerr(409, &e);
        }
        let new = g.id == 0;
        let id = match save(&st.db, &g, now) {
            Ok(id) => id,
            Err(e) => return jerr(500, &format!("db: {e}")),
        };
        let g = Group { id, ..g };
        ops_event(
            st,
            &format!(
                "group {id} {}: {}",
                if new { "added" } else { "changed" },
                describe(&g)
            ),
        );
        return jok(
            json!({"ok": true, "message": format!("Group {} saved{off}.", g.prefix), "group": g.json()}),
        );
    }
    let id = m.get("id").and_then(Value::as_i64).unwrap_or(0);
    let Some(g) = all.iter().find(|g| g.id == id).cloned() else {
        return jerr(404, &format!("no bot group {id}"));
    };
    match path {
        "/ops/bots/delete" => {
            if let Err(e) = remove(&st.db, id) {
                return jerr(500, &format!("db: {e}"));
            }
            ops_event(
                st,
                &format!("group {id} {} deleted ({} bots stop)", g.prefix, g.count),
            );
            jok(json!({"ok": true, "message": format!("Group {} deleted.", g.prefix)}))
        }
        _ => {
            let on = path == "/ops/bots/start";
            let ng = Group {
                enabled: on,
                ..g.clone()
            };
            if on {
                if let Err(e) = check_against(&ng, &all, max_total) {
                    return jerr(409, &e);
                }
            }
            if let Err(e) = save(&st.db, &ng, now) {
                return jerr(500, &format!("db: {e}"));
            }
            ops_event(
                st,
                &format!(
                    "group {id} {} {}",
                    g.prefix,
                    if on { "started" } else { "stopped" }
                ),
            );
            jok(
                json!({"ok": true, "message": format!("Group {} {}{off}.", g.prefix, if on { "started" } else { "stopped" }),
                       "group": ng.json()}),
            )
        }
    }
}

/// Where a bot is in the lobby now, from its account's session.
pub(crate) fn lobby_place(st: &Core, name: &str) -> Value {
    let login = name.to_ascii_lowercase();
    let acc: Option<i64> = st
        .db
        .query_row(
            "SELECT user_no FROM accounts WHERE login = ?1",
            [&login],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    let Some(acc) = acc else {
        return json!({"online": false, "account": false});
    };
    let s = st
        .sessions
        .values()
        .find(|s| s.account == Some(acc as u32) && s.in_lobby && !s.closing);
    let Some(s) = s else {
        return json!({"online": false, "account": true});
    };
    let room = s.room.and_then(|k| st.rooms.get(&k)).map(|r| {
        let phase = match r.state {
            crate::room::RoomPhase::Waiting => "waiting",
            crate::room::RoomPhase::Starting => "countdown",
            crate::room::RoomPhase::Playing => "playing",
        };
        json!({"id": format!("{}-{}", r.key.channel, r.key.no), "title": r.title, "phase": phase,
               "in_match": r.game.is_some() && r.state == crate::room::RoomPhase::Playing})
    });
    json!({"online": true, "account": true, "channel": s.channel, "room": room})
}

/// LG-391: `GET /ops/bots`: the server list's entries, every group with its bots, each bot's process and place.
pub fn status_json(shared: &Shared) -> Value {
    let sup = crate::net::lock(shared).bot_sup.clone();
    let procs: BTreeMap<String, crate::botsup::ProcStatus> = match &sup {
        Some(s) => crate::botsup::lock(s).status(std::time::Instant::now()),
        None => BTreeMap::new(),
    };
    let g = crate::net::lock(shared);
    let entries = crate::servers::entries(&g);
    let groups = match list(&g.db) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "message": format!("db: {e}")}),
    };
    let others: Vec<String> = g
        .opts
        .other_lobbies
        .iter()
        .map(|e| e.name.trim().to_string())
        .filter(|n| !n.is_empty())
        .collect();
    // bots the total cap leaves out (`wants` drops the later groups' bots): said on the group, else it waits forever
    let mut over: BTreeMap<i64, usize> = BTreeMap::new();
    if g.opts.bots_managed {
        let mut left = g.opts.bots_max_total as usize;
        for grp in groups.iter().filter(|x| x.enabled) {
            if usable_channels(grp, &entries).is_err() {
                continue;
            }
            let n = grp.names().len();
            let cut = n - n.min(left);
            left -= n - cut;
            if cut > 0 {
                over.insert(grp.id, cut);
            }
        }
    }
    let exe_missing = g.opts.bots_managed && !crate::botsup::bot_exe().is_file();
    let mut running = 0;
    let gj: Vec<Value> = groups
        .iter()
        .map(|grp| {
            let usable = usable_channels(grp, &entries);
            let bots: Vec<Value> = grp
                .names()
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let p = procs.get(name);
                    if p.is_some_and(|p| p.pid.is_some()) {
                        running += 1;
                    }
                    // the channel its process runs on (a following group's bots move), else the configured one
                    let ch = p.map(|p| p.channel).filter(|c| *c != 0).unwrap_or_else(|| {
                        usable.as_ref().map_or(0, |c| Group::channel_of(c, i as u32 + 1))
                    });
                    json!({
                        "name": name, "channel": ch,
                        "state": p.map_or(if grp.enabled && g.opts.bots_managed { "waiting" } else { "stopped" }, |p| p.state),
                        "pid": p.and_then(|p| p.pid), "restarts": p.map_or(0, |p| p.restarts),
                        "uptime_secs": p.map_or(0, |p| p.uptime_secs), "retry_in_secs": p.map_or(0, |p| p.retry_in_secs),
                        "last_exit": p.map_or(String::new(), |p| p.last_exit.clone()),
                        "note": p.map_or(String::new(), |p| p.note.clone()),
                        // OPS-34: a roaming bot's room or wait
                        "roam": p.map_or(String::new(), |p| p.roam.clone()),
                        "lobby": lobby_place(&g, name),
                    })
                })
                .collect();
            let mut v = grp.json();
            v["entry_name"] = json!(entries.iter().find(|e| e.id == grp.server_id).map(|e| e.name.clone()));
            v["problem"] = json!(usable.err().or_else(|| over.get(&grp.id).map(|n| format!(
                "{n} bot{} over bots.managed_max_total ({}): not started",
                if *n == 1 { "" } else { "s" },
                g.opts.bots_max_total
            ))));
            // OPS-15: where the followed player is and what the bots do about it
            if let RoomPick::Follow(nick) = &grp.room {
                let place = place_of_player(&g, &entries, nick);
                let (level, text) = follow_text(nick, &place, &entries, &others);
                v["follow"] = json!({"level": level, "text": text});
            }
            // OPS-34: what a roaming group covers
            if let RoomPick::Roam(per_room) = &grp.room {
                v["roam"] = json!({"text": roam_text(*per_room, &entries, &others)});
            }
            v["bots"] = json!(bots);
            v
        })
        .collect();
    // bots of a group no longer listed (deleted or shrunk) that are still being stopped
    let listed: std::collections::BTreeSet<String> = groups.iter().flat_map(Group::names).collect();
    let stopping: Vec<Value> = procs
        .iter()
        .filter(|(n, _)| !listed.contains(*n))
        .map(|(n, p)| json!({"name": n, "state": p.state, "pid": p.pid}))
        .collect();
    json!({
        "ok": true,
        "managed": g.opts.bots_managed,
        "exe_missing": exe_missing,
        "max_total": g.opts.bots_max_total,
        "per_group": MAX_PER_GROUP,
        "wanted": groups.iter().filter(|x| x.enabled).map(|x| x.count).sum::<u32>(),
        "running": running,
        "supervisor": sup.is_some(),
        "entries": entries.iter().map(|e| json!({"id": e.id, "name": e.name, "channels": e.channel_ids().collect::<Vec<_>>()}))
            .collect::<Vec<_>>(),
        // OPS-14: the entries naming ANOTHER lobby (`lobby.servers[].lobby`) are no entry of this lobby: its bots log in
        // here, so a group cannot target them; the form lists them disabled, with the address to run the group on
        "others": g.opts.other_lobbies.iter().map(|e| json!({"name": e.name.trim(), "lobby": e.lobby.trim()}))
            .collect::<Vec<_>>(),
        "groups": gj,
        "stopping": stopping,
    })
}

#[cfg(test)]
#[path = "botgroups_tests.rs"]
pub(crate) mod tests;
