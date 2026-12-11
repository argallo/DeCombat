//! Step files (`--steps FILE.jsonl [--steps-strict]`): a scenario as one JSON object per line, run inside the
//! process in the window and in headless runs. The steps put their input into the client's own input path (the
//! menu's [`MenuInput`]s, the game's [`DeviceInput`]s); the operating system's cursor, keyboard and focus are never
//! touched, so a window run may sit behind other windows without focus (`--no-activate`).
//!
//! A line: `{"do": VERB, ...arguments, ...schedule, "id": NAME, "timeout": S}`; empty lines and lines starting with
//! `#` or `//` are skipped. The steps run in order, one at a time; a step starts when all its schedule keys hold:
//! - `"at": S`: S seconds after the run started;
//! - `"after": S`: S seconds after the previous step finished (default [`DEFAULT_GAP_S`] when no `after` is given);
//! - `"on_screen": NAME`: the screen is NAME (`login`, `servers`, `channels`, `lobby`, `create`, `room`, `result`,
//!   `game`);
//! - `"on_event": NAME` or `{"ev": NAME, field: value, ...}`: such an event came after the previous step finished;
//! - `"on_room_ready": N`: the waiting room has N members or more and every other member is ready.
//!
//! `"optional": true` skips a step whose schedule never holds (a `step_skip` event) instead of failing it;
//! `"handled": true` on a click fails the step when the click changed nothing (a dead button).
//!
//! A step that waits longer than its `timeout` (default [`DEFAULT_TIMEOUT_S`] s) fails; a failed step writes a
//! `step_fail` event and the run goes on with the next step (a scenario lists every dead button, not the first).
//!
//! Verbs (menu verbs wait for a menu screen, game verbs for the match):
//! - `wait_screen {screen}`; `click {widget | x, y}`; `hover {widget | x, y}`; `type {text}` (in the match: into
//!   the chat box, as the keys would); `key {key, hold_ms}`
//!   (menu: enter escape tab backtab backspace space up down; game: w a s d space ctrl shift alt z q 1-5 (class keys) r i enter
//!   escape backspace f10 tab (the score key, held for `hold_ms`, CLI-1979); in the match enter / escape / backspace also go to the chat box, so `key enter`, `type
//!   {text}`, `key enter` sends a chat line or a local command such as `/network`);
//! - `look {yaw, pitch}` (degrees, exact); `fire {count, hold_ms, gap_ms}`; `slot {n}` (1-4); `reload`;
//!   `throw {hold_ms}`; `sprint {ms}` (forward + sprint); `crouch {ms}`; `jump`;
//! - `use {hold_ms}` (the use key pressed and let go after `hold_ms`, default 100, as a player's key; the client sends
//!   what that key sends, e.g. `UP_USE`); `walk_to {x, z, within, sprint}` (the view turns toward the point and the
//!   forward key is held, through the client's own movement, until the own body is within `within` units, default 40,
//!   flat distance; `sprint: true` holds the sprint key too; `jump: true` presses the jump key every 250 ms, CLI-1979; `jump_within: D` holds it once, while the point is D to D - 60
//!   units away, a running jump, CLI-1997; the forward key is let go when the step ends or fails);
//! - test pilot only: `clear_ai {range, quiet, per_target}` (the view turns to the nearest AI of another team within
//!   `range`, default 1500, and the fire key is held, until no AI was in range for `quiet` s, default 3; an AI fired
//!   at for `per_target` s, default 6, is left: it may stand behind a wall); `shoot_at {x, y, z, ms}` (the view turns
//!   to the point and the fire key is held for `ms`, default 2000; with the claws drawn that is the claw swing);
//!   `shoot_players {range, ms, gap_ms}` (the view follows the nearest remote player of another team within `range`,
//!   default 1500, for `ms`; the fire key is held, or pressed for one frame every `gap_ms` when that is above 0);
//!   `go_to {x, y, z, within, sprint}` (a way over the world's walkable grid, `dc_nav`, planned from the own body's
//!   place, walked waypoint by waypoint as `walk_to` does; planned again after 4 s without progress; no way fails the
//!   step);
//! - `shot {name}`; `burst {name, count, gap_ms}`; `mark {label}`;
//! - `expect {screen}` or `expect {event, match: {...}, min: {...}, within, since}` (the event after the previous
//!   step started, or any event of the run with `"since": "run"`; `min` compares numbers with `>=`);
//! - `dismiss` (closes the open box, the messenger window or the clan screen, if any);
//! - `leave` (ends the match window, back to the menu); `quit` (ends the run).
//!
//! Widgets: `SCREEN.NAME` ([`alias_command`], our own names for the ROM layout's buttons), `cmd:N` (the visible button
//! with command N), `part:N` (the screen sheet's part N), `ctl:LAYER/ID` (a control of the layout record),
//! `popup.ok` / `popup.yes` / `popup.no`. A click goes to the widget's centre as pointer move, press and release.
//! STRICT (`--steps-strict`): a widget without a rectangle, or one the hit-test at its centre does not find (another
//! control, or an open box, on top), fails the step; a strict run never sends a screen command directly
//! ([`MenuInput::Command`]). Without strict a widget without a rectangle is clicked by its command.
//!
//! Every click writes a `click` event: `handled` is true when the click changed anything (the screen, a box, a lobby
//! request, the drawn screen apart from the button's own hover / press look); a dead button is `handled: false`.
// DC-DEFAULT: CLI-GATE-T2-2 (staged) the scenario step files (gate T2), see reports/gate-steps_DC_DEFAULTS.md

use crate::events;
use crate::input::{Action, DeviceInput, InputSource, KeyboardMouse, ShellKey};
use crate::look::{LookParams, ViewAngles};
use crate::menu::{Menu, MenuInput, MenuKey};
use dc_sim::Commands;
use dc_ui_data::WidgetKind;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Seconds between two steps when a step names no `after`.
pub const DEFAULT_GAP_S: f64 = 0.25;
/// Seconds a step may wait for its schedule or its screen.
pub const DEFAULT_TIMEOUT_S: f64 = 30.0;

/// Where a pointer verb goes.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Widget(String),
    Point([f32; 2]),
}

/// What an `expect` checks.
#[derive(Debug, Clone, PartialEq)]
pub enum Expect {
    Screen(String),
    Event {
        ev: String,
        fields: Map<String, Value>,
        min: Map<String, Value>,
        /// Look at every event of the run (`"since": "run"`), not only those after the previous step started.
        from_run: bool,
    },
}

/// One verb with its arguments.
#[derive(Debug, Clone, PartialEq)]
pub enum Verb {
    WaitScreen(String),
    Click(Target),
    Hover(Target),
    Type(String),
    Key {
        key: String,
        hold_ms: u64,
    },
    Look {
        yaw: f32,
        pitch: f32,
    },
    Fire {
        count: u32,
        hold_ms: u64,
        gap_ms: u64,
    },
    Slot(u8),
    Reload,
    Throw {
        hold_ms: u64,
    },
    Sprint {
        ms: u64,
    },
    Crouch {
        ms: u64,
    },
    Jump,
    /// The use key pressed and let go after `hold_ms`.
    Use {
        hold_ms: u64,
    },
    /// The view turned toward a point and the forward key held until the own body is near it.
    WalkTo {
        x: f32,
        z: f32,
        within: f32,
        sprint: bool,
        /// CLI-1979: the jump key is pressed and let go every [`WALK_JUMP_MS`] while walking (a ledge or a low
        /// obstacle on the way).
        jump: bool,
        /// CLI-1997: one running jump: the jump key is held while the point is between this distance and
        /// [`RUN_JUMP_BAND`] less (the walk keeps its keys through the jump).
        jump_within: Option<f32>,
    },
    /// CLI-1998: test pilot: ask the server to put the own body at a point (the keyed test placement of the server,
    /// DSV-146: `place <KEY> x y z yaw` with the key of `DC_PLACE_KEY`); done once the body stands there. For a
    /// place no walk reaches in our collision (the step files say which).
    PlaceAt { at: [f32; 3], yaw: f32 },
    /// Test pilot: walk to a point along a way over the walkable grid of the world (`walk_to` for each waypoint).
    GoTo {
        at: [f32; 3],
        within: f32,
        sprint: bool,
    },
    /// Test pilot (CLI-1980): walk over the pickups lying within `range` units of the own body, nearest first (the
    /// jump key pressed now and then on the way), until none is left; a pickup still there after `per_target` s is
    /// left.
    Collect {
        range: f32,
        per_target: f32,
    },
    /// Test pilot: aim at the nearest AI of another team and fire until none is in range for `quiet` s.
    ClearAi {
        range: f32,
        quiet: f32,
        per_target: f32,
    },
    /// Test pilot: aim at the nearest player of another team for `ms`, one press every `gap_ms` (0: held); while the
    /// own team is `chase_team`, also run at that player (a claw of an infected reaches only at arm's length).
    ShootPlayers {
        range: f32,
        ms: u64,
        gap_ms: u64,
        chase_team: Option<u8>,
    },
    /// Test pilot: aim at a point and fire for `ms`.
    ShootAt {
        at: [f32; 3],
        ms: u64,
    },
    Shot(String),
    Burst {
        name: String,
        count: u32,
        gap_ms: u64,
    },
    Mark(String),
    Expect(Expect),
    /// Closes the open box (Escape to the box) when one is open; nothing otherwise.
    Dismiss,
    /// lobby20: a right press at a point (the messenger's friend row menu).
    Rclick([f32; 2]),
    Leave,
    Quit,
}

impl Verb {
    pub fn name(&self) -> &'static str {
        match self {
            Verb::WaitScreen(_) => "wait_screen",
            Verb::Click(_) => "click",
            Verb::Hover(_) => "hover",
            Verb::Type(_) => "type",
            Verb::Key { .. } => "key",
            Verb::Look { .. } => "look",
            Verb::Fire { .. } => "fire",
            Verb::Slot(_) => "slot",
            Verb::Reload => "reload",
            Verb::Throw { .. } => "throw",
            Verb::Sprint { .. } => "sprint",
            Verb::Crouch { .. } => "crouch",
            Verb::Jump => "jump",
            Verb::Use { .. } => "use",
            Verb::WalkTo { .. } => "walk_to",
            Verb::GoTo { .. } => "go_to",
            Verb::PlaceAt { .. } => "place",
            Verb::ShootPlayers { .. } => "shoot_players",
            Verb::ClearAi { .. } => "clear_ai",
            Verb::Collect { .. } => "collect",
            Verb::ShootAt { .. } => "shoot_at",
            Verb::Shot(_) => "shot",
            Verb::Burst { .. } => "burst",
            Verb::Mark(_) => "mark",
            Verb::Expect(_) => "expect",
            Verb::Dismiss => "dismiss",
            Verb::Rclick(_) => "rclick",
            Verb::Leave => "leave",
            Verb::Quit => "quit",
        }
    }

    /// Where the verb runs.
    fn place(&self) -> Place {
        match self {
            Verb::Click(_) | Verb::Hover(_) | Verb::Dismiss | Verb::Rclick(_) => Place::Menu,
            // `type` runs on a menu screen (its text box) and in the match (the chat box)
            Verb::Look { .. }
            | Verb::Fire { .. }
            | Verb::Slot(_)
            | Verb::Reload
            | Verb::Throw { .. }
            | Verb::Sprint { .. }
            | Verb::Crouch { .. }
            | Verb::Jump
            | Verb::Use { .. }
            | Verb::WalkTo { .. }
            | Verb::GoTo { .. }
            | Verb::PlaceAt { .. }
            | Verb::ShootPlayers { .. }
            | Verb::ClearAi { .. }
            | Verb::Collect { .. }
            | Verb::ShootAt { .. }
            | Verb::Leave => Place::Game,
            _ => Place::Any,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Menu,
    Game,
    Any,
}

/// When a step starts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct When {
    pub at: Option<f64>,
    pub after: f64,
    pub on_screen: Option<String>,
    pub on_event: Option<(String, Map<String, Value>)>,
    /// `"on_room_ready": N`: the waiting room has N members or more and every other member is ready.
    pub room_ready: Option<usize>,
}

/// One line of a step file.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub line: usize,
    pub id: String,
    pub verb: Verb,
    pub when: When,
    pub timeout: f64,
    /// `"handled": true` on a click: the click fails the step when it changed nothing (a dead button).
    pub require_handled: bool,
    /// `"optional": true`: a schedule that never holds skips the step (`step_skip`) instead of failing it.
    pub optional: bool,
}

fn num(o: &Map<String, Value>, k: &str) -> Option<f64> {
    o.get(k).and_then(Value::as_f64)
}

fn text(o: &Map<String, Value>, k: &str) -> Option<String> {
    o.get(k).and_then(Value::as_str).map(str::to_string)
}

fn need_text(o: &Map<String, Value>, k: &str, verb: &str) -> Result<String, String> {
    text(o, k).ok_or_else(|| format!("{verb} needs \"{k}\""))
}

fn ms(o: &Map<String, Value>, k: &str, default: u64) -> u64 {
    num(o, k).map_or(default, |v| v.max(0.0) as u64)
}

fn target(o: &Map<String, Value>, verb: &str) -> Result<Target, String> {
    if let Some(w) = text(o, "widget") {
        return Ok(Target::Widget(w));
    }
    match (num(o, "x"), num(o, "y")) {
        (Some(x), Some(y)) => Ok(Target::Point([x as f32, y as f32])),
        _ => Err(format!("{verb} needs \"widget\" or \"x\" and \"y\"")),
    }
}

fn event_match(v: &Value) -> Result<(String, Map<String, Value>), String> {
    match v {
        Value::String(s) => Ok((s.clone(), Map::new())),
        Value::Object(o) => {
            let ev = text(o, "ev").ok_or("on_event object needs \"ev\"")?;
            let mut m = o.clone();
            m.remove("ev");
            Ok((ev, m))
        }
        _ => Err("on_event: a name or an object".into()),
    }
}

/// Parses one step line (already a JSON object).
pub fn parse_step(line: usize, o: &Map<String, Value>) -> Result<Step, String> {
    let verb_name = text(o, "do").ok_or("no \"do\"")?;
    let v = verb_name.as_str();
    let verb = match v {
        "wait_screen" => Verb::WaitScreen(need_text(o, "screen", v)?),
        "click" => Verb::Click(target(o, v)?),
        "rclick" => match target(o, v)? {
            Target::Point(p) => Verb::Rclick(p),
            _ => return Err("rclick needs x and y".into()),
        },
        "hover" => Verb::Hover(target(o, v)?),
        "type" => Verb::Type(need_text(o, "text", v)?),
        "key" => Verb::Key {
            key: need_text(o, "key", v)?.to_ascii_lowercase(),
            hold_ms: ms(o, "hold_ms", 100),
        },
        "look" => Verb::Look {
            yaw: num(o, "yaw").ok_or("look needs \"yaw\"")? as f32,
            pitch: num(o, "pitch").unwrap_or(0.0) as f32,
        },
        "fire" => Verb::Fire {
            count: num(o, "count").unwrap_or(1.0).max(1.0) as u32,
            hold_ms: ms(o, "hold_ms", 60),
            gap_ms: ms(o, "gap_ms", 150),
        },
        "slot" => {
            let n = num(o, "n").ok_or("slot needs \"n\" (1-4)")?;
            if !(1.0..=4.0).contains(&n) {
                return Err("slot: n is 1..4".into());
            }
            Verb::Slot(n as u8)
        }
        "reload" => Verb::Reload,
        "throw" => Verb::Throw {
            hold_ms: ms(o, "hold_ms", 600),
        },
        "sprint" => Verb::Sprint {
            ms: ms(o, "ms", 1500),
        },
        "crouch" => Verb::Crouch {
            ms: ms(o, "ms", 1000),
        },
        "jump" => Verb::Jump,
        "use" => Verb::Use {
            hold_ms: ms(o, "hold_ms", 100),
        },
        "walk_to" => Verb::WalkTo {
            x: num(o, "x").ok_or("walk_to needs \"x\"")? as f32,
            z: num(o, "z").ok_or("walk_to needs \"z\"")? as f32,
            within: num(o, "within").unwrap_or(40.0).max(1.0) as f32,
            sprint: o.get("sprint") == Some(&Value::Bool(true)),
            jump: o.get("jump") == Some(&Value::Bool(true)),
            jump_within: num(o, "jump_within").map(|v| v.max(1.0) as f32),
        },
        "shoot_players" => Verb::ShootPlayers {
            range: num(o, "range").unwrap_or(1500.0).max(1.0) as f32,
            ms: num(o, "ms").unwrap_or(2000.0).max(0.0) as u64,
            gap_ms: num(o, "gap_ms").unwrap_or(0.0).max(0.0) as u64,
            chase_team: num(o, "chase_team").map(|t| t.clamp(0.0, 255.0) as u8),
        },
        "go_to" => Verb::GoTo {
            at: [
                num(o, "x").ok_or("go_to needs \"x\"")? as f32,
                num(o, "y").ok_or("go_to needs \"y\"")? as f32,
                num(o, "z").ok_or("go_to needs \"z\"")? as f32,
            ],
            within: num(o, "within").unwrap_or(40.0).max(1.0) as f32,
            sprint: o.get("sprint") == Some(&Value::Bool(true)),
        },
        "place" => Verb::PlaceAt {
            at: [
                num(o, "x").ok_or("place needs \"x\"")? as f32,
                num(o, "y").ok_or("place needs \"y\"")? as f32,
                num(o, "z").ok_or("place needs \"z\"")? as f32,
            ],
            yaw: num(o, "yaw").unwrap_or(0.0) as f32,
        },
        "clear_ai" => Verb::ClearAi {
            range: num(o, "range").unwrap_or(1500.0).max(1.0) as f32,
            quiet: num(o, "quiet").unwrap_or(3.0).max(0.1) as f32,
            per_target: num(o, "per_target").unwrap_or(6.0).max(0.5) as f32,
        },
        "collect" => Verb::Collect {
            range: num(o, "range").unwrap_or(600.0).max(1.0) as f32,
            per_target: num(o, "per_target").unwrap_or(8.0).max(0.5) as f32,
        },
        "shoot_at" => Verb::ShootAt {
            at: [
                num(o, "x").ok_or("shoot_at needs \"x\"")? as f32,
                num(o, "y").ok_or("shoot_at needs \"y\"")? as f32,
                num(o, "z").ok_or("shoot_at needs \"z\"")? as f32,
            ],
            ms: ms(o, "ms", 2000),
        },
        "shot" => Verb::Shot(need_text(o, "name", v)?),
        "burst" => Verb::Burst {
            name: need_text(o, "name", v)?,
            count: num(o, "count").unwrap_or(10.0).clamp(1.0, 200.0) as u32,
            gap_ms: ms(o, "gap_ms", 50),
        },
        "mark" => Verb::Mark(text(o, "label").unwrap_or_default()),
        "expect" => {
            if let Some(s) = text(o, "screen") {
                Verb::Expect(Expect::Screen(s))
            } else {
                let ev = text(o, "event").ok_or("expect needs \"screen\" or \"event\"")?;
                let obj = |k: &str| -> Result<Map<String, Value>, String> {
                    match o.get(k) {
                        None => Ok(Map::new()),
                        Some(Value::Object(m)) => Ok(m.clone()),
                        Some(_) => Err(format!("expect: \"{k}\" is an object")),
                    }
                };
                Verb::Expect(Expect::Event {
                    ev,
                    fields: obj("match")?,
                    min: obj("min")?,
                    from_run: text(o, "since").as_deref() == Some("run"),
                })
            }
        }
        "dismiss" => Verb::Dismiss,
        "leave" => Verb::Leave,
        "quit" => Verb::Quit,
        other => return Err(format!("unknown verb {other:?}")),
    };
    let on_event = match o.get("on_event") {
        Some(e) => Some(event_match(e)?),
        None => None,
    };
    // an expect with `within` waits that long; others wait for their schedule up to `timeout`
    let timeout = num(o, "timeout")
        .or_else(|| num(o, "within"))
        .unwrap_or(match &verb {
            Verb::Expect(Expect::Screen(_)) => 5.0,
            Verb::Expect(_) => 2.0,
            _ => DEFAULT_TIMEOUT_S,
        });
    Ok(Step {
        line,
        id: text(o, "id").unwrap_or_else(|| format!("L{line}")),
        when: When {
            at: num(o, "at"),
            after: num(o, "after").unwrap_or(DEFAULT_GAP_S).max(0.0),
            on_screen: text(o, "on_screen"),
            on_event,
            room_ready: num(o, "on_room_ready").map(|n| n.max(1.0) as usize),
        },
        require_handled: o.get("handled") == Some(&Value::Bool(true)),
        optional: o.get("optional") == Some(&Value::Bool(true)),
        verb,
        timeout,
    })
}

/// Parses a step file. Errors name the line.
pub fn parse(src: &str) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    for (i, raw) in src.lines().enumerate() {
        let n = i + 1;
        let t = raw.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
            continue;
        }
        let v: Value = serde_json::from_str(t).map_err(|e| format!("line {n}: {e}"))?;
        let o = v
            .as_object()
            .ok_or_else(|| format!("line {n}: not an object"))?;
        out.push(parse_step(n, o).map_err(|e| format!("line {n}: {e}"))?);
    }
    Ok(out)
}

// ----------------------------------------------------------------------------------------------- widgets

/// The top bar every front-end screen after the login shares.
const BAR: &[(&str, i32)] = &[
    ("option", 301),
    ("settings", 301),
    ("report", 627),
    ("help", 302),
    ("exit_game", 303),
];
/// The lobby pages' upper and lower bars (lobby, room creation, waiting room).
const LOBBY_BAR: &[(&str, i32)] = &[
    ("market", 622),
    ("shop", 61),
    ("modification", 184),
    ("clan", 168),
    ("messenger", 310),
    ("inbox", 619),
    ("chat_send", 117),
];

/// The command of our widget name `name` on screen `screen` (the button commands of the user's ROM layout pages).
// OBSERVED: the ROM layout pages of the user's ROM as dc-client's sheets build them (the gate-steps widget dump,
// report reports/gate-steps.md); the screens' own command constants
pub fn alias_command(screen: &str, name: &str) -> Option<i32> {
    use crate::menu::{channels, create, lobby, login, room, servers, shop, tuning};
    let own: &[(&str, i32)] = match screen {
        "login" => &[
            ("ok", login::CMD_LOGIN),
            ("login", login::CMD_LOGIN),
            ("quit", login::CMD_QUIT),
            ("remember", login::CMD_REMEMBER),
            ("register", login::CMD_REGISTER),
            ("find_id", 10000),
            ("find_pw", 10001),
            ("web_a", 10002),
            ("web_b", 10003),
        ],
        "servers" => &[
            ("refresh", servers::CMD_RELOAD_LIST),
            ("enter", servers::CMD_ENTER),
            ("messenger", servers::CMD_FRIENDS_PANEL),
        ],
        // the channel list has no separate back button in the ROM page: its way back is the server-list button
        "channels" => &[
            ("server_list", channels::CMD_SERVER_LIST),
            ("back", channels::CMD_SERVER_LIST),
            ("refresh", channels::CMD_RELOAD_LIST),
            ("enter", channels::CMD_ENTER),
        ],
        "lobby" => &[
            ("enter", lobby::CMD_ENTER),
            ("quick_start", lobby::CMD_QUICK),
            ("create", lobby::CMD_CREATE),
            ("change_channel", lobby::CMD_CHANGE_CHANNEL),
            ("change_server", lobby::CMD_EXIT),
            ("exit", lobby::CMD_EXIT),
        ],
        "create" => &[
            ("ok", create::CMD_OK),
            ("cancel", create::CMD_CANCEL),
            ("lock", create::CMD_LOCK_CHECK),
            ("more_players", create::CMD_MORE_PLAYERS),
            ("fewer_players", create::CMD_FEWER_PLAYERS),
            ("mode_menu", create::CMD_MODE_LIST),
        ],
        "room" => &[
            ("start", room::CMD_START),
            ("ready", room::CMD_READY),
            ("exit", room::CMD_EXIT),
            ("team", room::CMD_TEAM),
            ("invite", room::CMD_INVITE),
            ("password", 20),
            ("map", room::CMD_MAP),
            ("mode", room::CMD_MODE),
            ("goal", room::CMD_GOAL),
            ("players", room::CMD_PLAYERS),
            ("arms", 600),
        ],
        "result" => &[("exit", crate::matchexit::RESULT_CMD_EXIT)],
        // w3-shop
        "shop" => &[
            ("exit", shop::CMD_EXIT),
            ("weapons", shop::CMD_TAB_WEAPONS),
            ("body", shop::CMD_TAB_BODY),
            ("market_tab", shop::CMD_TAB_MARKET),
            ("inbox_tab", shop::CMD_TAB_INBOX),
            ("buy", shop::CMD_BUY),
            ("equip", shop::CMD_WEAR),
            ("page_back", shop::CMD_PAGE_BACK),
            ("page_next", shop::CMD_PAGE_FWD),
        ],
        "tuning" => &[("exit", shop::CMD_EXIT), ("buy", tuning::CMD_BUY)],
        // w3-clan: the clan screen's own buttons
        "clan" => &[
            ("exit", crate::menu::clan::CMD_EXIT),
            ("back", crate::menu::clan::CMD_EXIT),
            ("manage", crate::menu::clan::CMD_MANAGE),
            ("new_clan", crate::menu::clan::CMD_CREATE),
            ("find", crate::menu::clan::CMD_FIND),
            ("war", crate::menu::clan::CMD_WAR),
            ("quit_clan", crate::menu::clan::CMD_LEAVE),
            ("notice", crate::menu::clan::CMD_NOTICE),
            ("invite_option", crate::menu::clan::CMD_INVITE_OPTION),
        ],
        _ => &[],
    };
    let bars: &[&[(&str, i32)]] = match screen {
        "servers" | "channels" => &[BAR],
        "lobby" | "create" | "room" | "shop" | "tuning" | "clan" => &[BAR, LOBBY_BAR],
        _ => &[],
    };
    own.iter()
        .chain(bars.iter().flat_map(|b| b.iter()))
        .find(|(n, _)| *n == name)
        .map(|(_, c)| *c)
}

/// Our name of sheet part `i` on the current screen: the alias of its command, `cmd:N`, or `ctl:LAYER/ID`.
pub fn widget_name(menu: &Menu, i: usize) -> String {
    let screen = menu.screen_name();
    let Some(p) = menu.sheet().parts.get(i) else {
        return format!("part:{i}");
    };
    if p.command != 0 {
        for name in ALIAS_NAMES {
            if alias_command(screen, name) == Some(p.command) {
                return format!("{screen}.{name}");
            }
        }
        return format!("cmd:{}", p.command);
    }
    format!("ctl:{}/{}", p.layer, p.id)
}

/// Every alias name (for [`widget_name`]'s reverse look-up; the first one of a command wins).
const ALIAS_NAMES: &[&str] = &[
    "ok",
    "login",
    "quit",
    "remember",
    "find_id",
    "find_pw",
    "web_a",
    "web_b",
    "refresh",
    "enter",
    "server_list",
    "quick_start",
    "create",
    "change_channel",
    "change_server",
    "exit",
    "cancel",
    "lock",
    "more_players",
    "fewer_players",
    "mode_menu",
    "start",
    "ready",
    "team",
    "invite",
    "password",
    "map",
    "mode",
    "goal",
    "players",
    "arms",
    "option",
    "report",
    "help",
    "exit_game",
    "market",
    "shop",
    "modification",
    "clan",
    "messenger",
    "inbox",
    "chat_send",
    "weapons",
    "body",
    "market_tab",
    "inbox_tab",
    "buy",
    "equip",
    "page_back",
    "page_next",
    "back",
    "manage",
    "new_clan",
    "find",
    "war",
    "quit_clan",
    "notice",
    "invite_option",
];

/// Where a widget is.
#[derive(Debug, Clone, PartialEq)]
pub enum Resolved {
    /// Sheet part `part` (its centre `at`).
    Part {
        part: usize,
        at: [f32; 2],
        command: i32,
        enabled: bool,
    },
    /// Button `n` of the open box.
    Popup { n: usize, at: [f32; 2] },
    /// The screen has no visible control for the widget (`command`: the command it stands for, when known).
    NoRect { command: Option<i32>, why: String },
    /// The widget belongs to another screen (the step waits for it).
    OtherScreen(String),
}

fn centre(r: [i32; 4]) -> [f32; 2] {
    [
        r[0] as f32 + r[2] as f32 / 2.0,
        r[1] as f32 + r[3] as f32 / 2.0,
    ]
}

fn find_part(menu: &Menu, pick: impl Fn(&crate::menu::sheet::Part) -> bool) -> Option<usize> {
    let s = menu.sheet();
    (0..s.parts.len()).find(|&i| pick(&s.parts[i]) && s.visible(i))
}

/// Resolves a widget name on the current screen.
pub fn resolve(menu: &Menu, name: &str) -> Resolved {
    let screen = menu.screen_name();
    if let Some(b) = name.strip_prefix("popup.") {
        let n = match b {
            "ok" | "yes" => 0,
            "no" | "cancel" => 1,
            _ => {
                return Resolved::NoRect {
                    command: None,
                    why: format!("unknown box button {b:?}"),
                }
            }
        };
        return match menu.popup().and_then(|p| p.buttons().get(n).copied()) {
            Some(r) => Resolved::Popup { n, at: centre(r) },
            None => Resolved::NoRect {
                command: None,
                why: "no box with that button is open".into(),
            },
        };
    }
    let by_part = |i: Option<usize>, command: Option<i32>, what: String| match i {
        Some(i) => {
            let p = &menu.sheet().parts[i];
            Resolved::Part {
                part: i,
                at: centre(p.rect()),
                command: p.command,
                enabled: p.enabled,
            }
        }
        None => Resolved::NoRect {
            command,
            why: format!("no visible control for {what} on {screen}"),
        },
    };
    if let Some(n) = name.strip_prefix("cmd:") {
        let Ok(c) = n.parse::<i32>() else {
            return Resolved::NoRect {
                command: None,
                why: format!("bad command {n:?}"),
            };
        };
        let i = find_part(menu, |p| {
            matches!(p.kind, WidgetKind::Button | WidgetKind::CheckButton) && p.command == c
        });
        return by_part(i, Some(c), format!("command {c}"));
    }
    if let Some(n) = name.strip_prefix("part:") {
        let i = n
            .parse::<usize>()
            .ok()
            .filter(|i| *i < menu.sheet().parts.len() && menu.sheet().visible(*i));
        return by_part(i, None, format!("part {n}"));
    }
    if let Some(n) = name.strip_prefix("ctl:") {
        let mut it = n.split('/');
        let layer = it.next().and_then(|x| x.parse::<i32>().ok());
        let id = it.next().and_then(|x| x.parse::<i32>().ok());
        let (Some(layer), Some(id)) = (layer, id) else {
            return Resolved::NoRect {
                command: None,
                why: format!("ctl:LAYER/ID, got {n:?}"),
            };
        };
        let i = find_part(menu, |p| {
            p.layer == layer
                && p.id == id
                && matches!(
                    p.kind,
                    WidgetKind::Button | WidgetKind::CheckButton | WidgetKind::EditBox
                )
        });
        return by_part(i, None, format!("control {layer}/{id}"));
    }
    let Some((scr, alias)) = name.split_once('.') else {
        return Resolved::NoRect {
            command: None,
            why: format!("widget {name:?}: SCREEN.NAME, cmd:N, part:N, ctl:L/ID or popup.X"),
        };
    };
    if scr != screen {
        return Resolved::OtherScreen(scr.to_string());
    }
    match (scr, alias) {
        ("login", "id") | ("login", "password") => {
            let id = if alias == "id" { 9 } else { 10 };
            let i = find_part(menu, |p| p.kind == WidgetKind::EditBox && p.id == id);
            return by_part(i, None, format!("the {alias} box"));
        }
        _ => {}
    }
    match alias_command(scr, alias) {
        Some(c) => {
            let i = find_part(menu, |p| {
                matches!(p.kind, WidgetKind::Button | WidgetKind::CheckButton) && p.command == c
            });
            by_part(i, Some(c), format!("{name} (command {c})"))
        }
        None => Resolved::NoRect {
            command: None,
            why: format!("unknown widget {name:?}"),
        },
    }
}

// ----------------------------------------------------------------------------------------------- the click probe

/// What a click may change, before and after it.
#[derive(Debug, Clone, PartialEq)]
struct Probe {
    screen: &'static str,
    boxes: Vec<String>,
    sent: u64,
    outcome: bool,
    quit: bool,
    drawn: u64,
    windows: Vec<usize>,
    sounds: u64,
}

fn probe(menu: &mut Menu) -> Probe {
    // the drawn cursor follows the pointer: a pointer move is not a click's effect
    let mut items = menu.items_at(0.0);
    items.retain(|i| !crate::menu::cursor::is_cursor(i));
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{items:?}").hash(&mut h);
    let s = menu.sheet();
    let windows = (0..s.parts.len())
        .filter(|&i| s.parts[i].kind == WidgetKind::Window && s.visible(i))
        .collect();
    Probe {
        screen: menu.screen_name(),
        boxes: menu.popup().map(|p| p.text.clone()).into_iter().collect(),
        sent: menu.link_sent(),
        outcome: menu.has_outcome(),
        quit: menu.quitting(),
        drawn: h.finish(),
        windows,
        sounds: events::sound_starts().0,
    }
}

/// The click event's body from the states before and after a click (and the dropdown events of the windows it
/// opened).
fn click_body(menu: &Menu, before: &Probe, after: &Probe, cmd: i32) -> (Value, bool) {
    let mut effects = Vec::new();
    if before.screen != after.screen {
        effects.push("screen");
    }
    if before.boxes != after.boxes {
        effects.push("box");
    }
    if before.sent != after.sent {
        effects.push("lobby_request");
    }
    if before.outcome != after.outcome {
        effects.push("match");
    }
    if before.quit != after.quit {
        effects.push("quit");
    }
    if before.drawn != after.drawn {
        effects.push("draw");
    }
    let handled = !effects.is_empty();
    let sound = (after.sounds != before.sounds).then(|| events::sound_starts().1);
    if before.screen == after.screen {
        let s = menu.sheet();
        for &w in after.windows.iter().filter(|w| !before.windows.contains(w)) {
            let items = (0..s.parts.len())
                .filter(|&i| {
                    s.parts[i].parent == Some(w)
                        && s.visible(i)
                        && matches!(
                            s.parts[i].kind,
                            WidgetKind::Button | WidgetKind::CheckButton
                        )
                })
                .count();
            events::emit(
                "dropdown",
                json!({ "layer": s.parts[w].layer, "items": items, "open": true }),
            );
        }
    }
    let handler = handled.then(|| format!("{}:{cmd}", before.screen));
    (
        json!({ "handled": handled, "handler": handler, "effects": effects, "sound": sound.flatten(),
                "screen": before.screen, "screen_after": after.screen }),
        handled,
    )
}

fn merge(a: Value, b: Value) -> Value {
    let mut m = a.as_object().cloned().unwrap_or_default();
    if let Value::Object(o) = b {
        m.extend(o);
    }
    Value::Object(m)
}

/// Clicks at `p` (pointer move, press, release) and writes the click event; returns whether it was handled.
pub fn click_at(menu: &mut Menu, p: [f32; 2], widget: &str, enabled: bool) -> bool {
    menu.input(MenuInput::Move(p));
    let cmd = menu
        .sheet()
        .hit(p)
        .map_or(0, |i| menu.sheet().parts[i].command);
    let before = probe(menu);
    menu.input(MenuInput::Press(p));
    menu.input(MenuInput::Release(p));
    let after = probe(menu);
    let (body, handled) = click_body(menu, &before, &after, cmd);
    events::emit(
        "click",
        merge(
            json!({ "widget": widget, "x": p[0], "y": p[1], "enabled": enabled, "via": "pointer" }),
            body,
        ),
    );
    handled
}

/// Watches the user's own clicks in a window run (the press's state, compared at the release).
#[derive(Debug, Default)]
pub struct ClickWatch {
    pressed: Option<(Probe, [f32; 2], String, i32)>,
}

impl ClickWatch {
    /// Feeds one pointer input of the user to the menu and writes its click / hover event.
    pub fn input(&mut self, menu: &mut Menu, ev: MenuInput) {
        if !events::on() {
            menu.input(ev);
            return;
        }
        match ev {
            MenuInput::Press(p) => {
                let hit = menu.sheet().hit(p);
                let name = hit.map_or_else(|| "none".into(), |i| widget_name(menu, i));
                let cmd = hit.map_or(0, |i| menu.sheet().parts[i].command);
                self.pressed = Some((probe(menu), p, name, cmd));
                menu.input(ev);
            }
            MenuInput::Release(p) => {
                menu.input(ev);
                if let Some((before, at, name, cmd)) = self.pressed.take() {
                    let after = probe(menu);
                    let (body, _) = click_body(menu, &before, &after, cmd);
                    events::emit(
                        "click",
                        merge(
                            json!({ "widget": name, "x": at[0], "y": at[1], "release": [p[0], p[1]],
                                    "via": "user" }),
                            body,
                        ),
                    );
                }
            }
            MenuInput::Move(p) => {
                let before = menu.sheet().hit(p);
                menu.input(ev);
                hover_event(menu, p, before);
            }
            other => menu.input(other),
        }
    }
}

thread_local! {
    static LAST_HOVER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn hover_event(menu: &Menu, p: [f32; 2], hit: Option<usize>) {
    if LAST_HOVER.with(|c| c.replace(hit)) == hit {
        return;
    }
    let widget = hit.map(|i| widget_name(menu, i));
    events::emit(
        "hover",
        json!({ "widget": widget, "x": p[0], "y": p[1], "screen": menu.screen_name() }),
    );
}

// ----------------------------------------------------------------------------------------------- the runner

/// Where the runner is called from this frame.
pub enum Here<'a> {
    Menu(&'a mut Menu),
    Game {
        view: &'a mut ViewAngles,
        out: &'a mut Vec<DeviceInput>,
    },
}

impl Here<'_> {
    fn screen(&self) -> String {
        match self {
            Here::Menu(m) => m.screen_name().to_string(),
            Here::Game { .. } => "game".into(),
        }
    }
}

/// An input or a shot due later (key holds, fire sequences, bursts).
#[derive(Debug, Clone, PartialEq)]
enum Timed {
    Device(DeviceInput),
    Shot(String),
}

enum Outcome {
    Done,
    Wait(String),
    Fail(String),
}

/// The step runner.
pub struct StepRunner {
    steps: Vec<Step>,
    strict: bool,
    next: usize,
    started: Instant,
    /// When the current step began waiting.
    waiting_since: Option<Instant>,
    prev_done: Instant,
    /// The event sequence when the previous step finished (`on_event` looks after it) and started (`expect`).
    prev_seq: u64,
    prev_start_seq: u64,
    /// The event sequence when the current step's schedule first held.
    cur_start_seq: Option<u64>,
    timed: VecDeque<(Instant, Timed)>,
    shots: VecDeque<String>,
    /// Chat-box presses of the game verbs (`type`, `key enter` ...), taken by the match window each frame.
    chat: VecDeque<crate::hud::chat::ChatPress>,
    /// CLI-1953: presses of the world map key not yet taken by the window.
    map_presses: u32,
    /// CLI-1979: the score key is held until then.
    board_until: Option<Instant>,
    /// CLI-1998: console lines for the server (the keyed placement requests), taken by the session each tick.
    console: VecDeque<String>,
    /// CLI-1998: the point and time of the last placement request of the running `place` step.
    place_sent: Option<([f32; 3], Instant)>,
    quit: bool,
    leave: bool,
    pub ok: usize,
    pub failed: Vec<String>,
    finished: bool,
}

impl StepRunner {
    pub fn new(steps: Vec<Step>, strict: bool) -> StepRunner {
        let now = Instant::now();
        StepRunner {
            steps,
            strict,
            next: 0,
            started: now,
            waiting_since: None,
            prev_done: now,
            prev_seq: 0,
            prev_start_seq: 0,
            cur_start_seq: None,
            timed: VecDeque::new(),
            shots: VecDeque::new(),
            chat: VecDeque::new(),
            map_presses: 0,
            board_until: None,
            console: VecDeque::new(),
            place_sent: None,
            quit: false,
            leave: false,
            ok: 0,
            failed: Vec::new(),
            finished: false,
        }
    }

    pub fn done(&self) -> bool {
        self.next >= self.steps.len() && self.timed.is_empty()
    }

    fn schedule(&mut self, at: Instant, t: Timed) {
        let i = self.timed.iter().position(|(w, _)| *w > at);
        match i {
            Some(i) => self.timed.insert(i, (at, t)),
            None => self.timed.push_back((at, t)),
        }
    }

    /// One frame of the runner.
    pub fn poll(&mut self, here: &mut Here) {
        let now = Instant::now();
        let had_timed = !self.timed.is_empty();
        while let Some((t, _)) = self.timed.front() {
            if *t > now {
                break;
            }
            let Some((_, x)) = self.timed.pop_front() else {
                break;
            };
            match (x, &mut *here) {
                (Timed::Shot(n), _) => self.shots.push_back(n),
                (Timed::Device(d), Here::Game { out, .. }) => out.push(d),
                // a hold released after the match ended: nothing holds it any more
                (Timed::Device(_), Here::Menu(_)) => {}
            }
        }
        if !self.timed.is_empty() {
            return;
        }
        if had_timed {
            self.prev_done = now;
            self.prev_seq = events::last_seq();
        }
        if self.next >= self.steps.len() {
            if !self.finished {
                self.finished = true;
                events::emit(
                    "steps_done",
                    json!({ "ok": self.ok, "failed": self.failed.len() }),
                );
            }
            return;
        }
        let step = self.steps[self.next].clone();
        let since = *self.waiting_since.get_or_insert(now);
        let waited = now.duration_since(since).as_secs_f64();
        if let Some(why) = self.not_yet(&step, here, now) {
            if waited > step.timeout && step.optional {
                events::emit(
                    "step_skip",
                    json!({ "id": step.id, "line": step.line, "verb": step.verb.name(), "why": why }),
                );
                self.finish_skip();
            } else if waited > step.timeout {
                self.finish(
                    &step,
                    Err(format!("timeout after {:.1} s: {why}", step.timeout)),
                );
            }
            return;
        }
        self.cur_start_seq.get_or_insert_with(events::last_seq);
        match self.run(&step, here, now) {
            Outcome::Done => self.finish(&step, Ok(())),
            Outcome::Fail(why) => self.finish(&step, Err(why)),
            Outcome::Wait(why) => {
                if waited > step.timeout {
                    // a walk (or a chase) that gave up lets its keys go
                    if let (
                        Verb::WalkTo { .. }
                        | Verb::GoTo { .. }
                        | Verb::ShootPlayers { .. }
                        | Verb::Collect { .. },
                        Here::Game { out, .. },
                    ) = (&step.verb, &mut *here)
                    {
                        out.push(DeviceInput::Action(Action::Forward, false));
                        out.push(DeviceInput::Action(Action::Sprint, false));
                        out.push(DeviceInput::Action(Action::Jump, false));
                    }
                    // an aim that gave up stops firing
                    if matches!(
                        step.verb,
                        Verb::ClearAi { .. } | Verb::ShootAt { .. } | Verb::ShootPlayers { .. }
                    ) {
                        set_aim_order(None);
                    }
                    self.finish(
                        &step,
                        Err(format!("timeout after {:.1} s: {why}", step.timeout)),
                    );
                }
            }
        }
    }

    /// Why the step's schedule does not hold yet (`None`: it holds).
    fn not_yet(&self, s: &Step, here: &Here, now: Instant) -> Option<String> {
        if let Some(at) = s.when.at {
            if now.duration_since(self.started).as_secs_f64() < at {
                return Some(format!("at {at} s"));
            }
        }
        if now.duration_since(self.prev_done).as_secs_f64() < s.when.after {
            return Some(format!("after {} s", s.when.after));
        }
        let screen = here.screen();
        if let Some(want) = &s.when.on_screen {
            if *want != screen {
                return Some(format!("screen {want} (now {screen})"));
            }
        }
        if let Some((ev, fields)) = &s.when.on_event {
            if !events::since(self.prev_seq)
                .iter()
                .any(|e| e.matches(ev, fields))
            {
                return Some(format!("event {ev}"));
            }
        }
        if let Some(n) = s.when.room_ready {
            match here {
                Here::Menu(m) if room_ready(m, n) => {}
                _ => return Some(format!("{n} members in the waiting room, the others ready")),
            }
        }
        match (s.verb.place(), here) {
            (Place::Menu, Here::Game { .. }) => Some("a menu screen (the match runs)".into()),
            (Place::Game, Here::Menu(_)) => Some(format!("the match (screen {screen})")),
            _ => None,
        }
    }

    fn finish_skip(&mut self) {
        self.next += 1;
        self.waiting_since = None;
        self.prev_start_seq = self.cur_start_seq.take().unwrap_or_else(events::last_seq);
        self.prev_done = Instant::now();
        self.prev_seq = events::last_seq();
    }

    fn finish(&mut self, s: &Step, r: Result<(), String>) {
        let screen = events::current_screen();
        match r {
            Ok(()) => {
                self.ok += 1;
                events::emit(
                    "step",
                    json!({ "id": s.id, "line": s.line, "verb": s.verb.name(), "status": "ok" }),
                );
            }
            Err(why) => {
                println!(
                    "dc-client steps: step {} (line {}) {} failed: {why}",
                    s.id,
                    s.line,
                    s.verb.name()
                );
                self.failed
                    .push(format!("{} {}: {why}", s.id, s.verb.name()));
                events::emit(
                    "step_fail",
                    json!({ "id": s.id, "line": s.line, "verb": s.verb.name(), "why": why, "screen": screen,
                            "widget": match &s.verb { Verb::Click(Target::Widget(w)) | Verb::Hover(Target::Widget(w)) => Some(w.clone()), _ => None } }),
                );
            }
        }
        self.next += 1;
        self.waiting_since = None;
        self.prev_start_seq = self.cur_start_seq.take().unwrap_or_else(events::last_seq);
        if self.timed.is_empty() {
            self.prev_done = Instant::now();
            self.prev_seq = events::last_seq();
        }
    }

    fn run(&mut self, s: &Step, here: &mut Here, now: Instant) -> Outcome {
        match &s.verb {
            Verb::WaitScreen(want) => {
                let screen = here.screen();
                if *want == screen {
                    Outcome::Done
                } else {
                    Outcome::Wait(format!("screen {want} (now {screen})"))
                }
            }
            Verb::Click(t) | Verb::Hover(t) => {
                let Here::Menu(menu) = here else {
                    return Outcome::Wait("a menu screen".into());
                };
                let click = matches!(s.verb, Verb::Click(_));
                self.pointer(menu, t, click, s.require_handled)
            }
            Verb::Rclick(p) => {
                let Here::Menu(menu) = here else {
                    return Outcome::Wait("a menu screen".into());
                };
                menu.input(MenuInput::Move(*p));
                menu.input(MenuInput::PressAlt(*p));
                Outcome::Done
            }
            Verb::Dismiss => {
                // the open box, the messenger window or the clan screen (w3-clan), or (w3-shop) the shop or tuning screen a lobby bar button opened (Escape = its Exit)
                if let Here::Menu(menu) = here {
                    if menu.dismissable() || matches!(menu.screen_name(), "shop" | "tuning") {
                        menu.input(MenuInput::Key(MenuKey::Escape));
                    }
                    // w3-options: an open options / report / help box closes too
                    if menu.overlay_open() {
                        menu.input(MenuInput::Key(MenuKey::Escape));
                    }
                }
                Outcome::Done
            }
            Verb::Type(text) => {
                match here {
                    Here::Menu(menu) => {
                        for c in text.chars() {
                            menu.input(MenuInput::Char(c));
                        }
                    }
                    // the match: the text goes to the chat box one key at a time, as typed keys would
                    Here::Game { .. } => {
                        for c in text.chars() {
                            self.chat
                                .push_back(crate::hud::chat::ChatPress::Text(c.to_string()));
                        }
                    }
                }
                Outcome::Done
            }
            Verb::Key { key, hold_ms } => match here {
                Here::Menu(menu) => match menu_key_named(key) {
                    Some(k) => {
                        menu.input(MenuInput::Key(k));
                        Outcome::Done
                    }
                    None => Outcome::Fail(format!("no menu key {key:?}")),
                },
                Here::Game { out, .. } => match game_key_named(key) {
                    // the chat box sees these as the window's key handler would show them to it
                    Some(GameKey::Chat(p)) => {
                        self.chat.push_back(p);
                        Outcome::Done
                    }
                    Some(GameKey::Map) => {
                        self.map_presses += 1;
                        Outcome::Done
                    }
                    Some(GameKey::Board) => {
                        self.board_until = Some(now + Duration::from_millis(*hold_ms));
                        Outcome::Done
                    }
                    Some(GameKey::Hold(a)) => {
                        out.push(DeviceInput::Action(a, true));
                        self.schedule(
                            now + Duration::from_millis(*hold_ms),
                            Timed::Device(DeviceInput::Action(a, false)),
                        );
                        Outcome::Done
                    }
                    Some(GameKey::Press(d)) => {
                        out.extend(d);
                        Outcome::Done
                    }
                    None => Outcome::Fail(format!("no game key {key:?}")),
                },
            },
            Verb::Look { yaw, pitch } => {
                if let Here::Game { view, .. } = here {
                    view.yaw = yaw.to_radians();
                    view.pitch = pitch.to_radians();
                }
                Outcome::Done
            }
            Verb::Fire {
                count,
                hold_ms,
                gap_ms,
            } => {
                let mut t = now;
                for _ in 0..*count {
                    self.schedule(t, Timed::Device(DeviceInput::Fire(true)));
                    t += Duration::from_millis(*hold_ms);
                    self.schedule(t, Timed::Device(DeviceInput::Fire(false)));
                    t += Duration::from_millis(*gap_ms);
                }
                self.flush_now(here, now);
                Outcome::Done
            }
            Verb::Throw { hold_ms } => {
                self.schedule(now, Timed::Device(DeviceInput::Fire(true)));
                self.schedule(
                    now + Duration::from_millis(*hold_ms),
                    Timed::Device(DeviceInput::Fire(false)),
                );
                self.flush_now(here, now);
                Outcome::Done
            }
            Verb::Slot(n) => {
                if let Here::Game { out, .. } = here {
                    out.push(DeviceInput::Slot(n - 1));
                }
                Outcome::Done
            }
            Verb::Reload => {
                if let Here::Game { out, .. } = here {
                    out.push(DeviceInput::Reload);
                }
                Outcome::Done
            }
            Verb::Sprint { ms } => {
                self.hold(here, now, &[Action::Forward, Action::Sprint], *ms);
                Outcome::Done
            }
            Verb::Crouch { ms } => {
                self.hold(here, now, &[Action::Crouch], *ms);
                Outcome::Done
            }
            Verb::Jump => {
                self.hold(here, now, &[Action::Jump], 100);
                Outcome::Done
            }
            Verb::Use { hold_ms } => {
                if let Here::Game { out, .. } = here {
                    out.push(DeviceInput::Use);
                    self.schedule(
                        now + Duration::from_millis(*hold_ms),
                        Timed::Device(DeviceInput::UseUp),
                    );
                }
                Outcome::Done
            }
            Verb::ClearAi {
                range,
                quiet,
                per_target,
            } => {
                let order = AimOrder::Ai {
                    range: *range,
                    per_target: *per_target,
                };
                let a = aim_state_order(order, now);
                let since_seen = now.duration_since(a.seen.unwrap_or(a.since)).as_secs_f32();
                if since_seen >= *quiet {
                    set_aim_order(None);
                    Outcome::Done
                } else {
                    Outcome::Wait(format!(
                        "an AI in range {:.1} s ago ({} left as unreachable)",
                        since_seen, a.left
                    ))
                }
            }
            Verb::Collect { range, per_target } => {
                let Here::Game { view, out } = here else {
                    return Outcome::Wait("the match".into());
                };
                let Some(pos) = own_position() else {
                    return Outcome::Wait("the own body's place".into());
                };
                match collect_toward(pos, *range, *per_target, now) {
                    None => {
                        out.push(DeviceInput::Action(Action::Forward, false));
                        out.push(DeviceInput::Action(Action::Jump, false));
                        Outcome::Done
                    }
                    Some((yaw, at)) => {
                        view.yaw = yaw;
                        out.push(DeviceInput::Action(Action::Forward, true));
                        let phase =
                            now.duration_since(self.started).as_millis() as u64 / WALK_JUMP_MS;
                        out.push(DeviceInput::Action(Action::Jump, phase.is_multiple_of(4)));
                        Outcome::Wait(format!(
                            "own body at ({:.0}, {:.0}), walking to the pickup at ({:.0}, {:.0}, {:.0})",
                            pos[0], pos[2], at[0], at[1], at[2]
                        ))
                    }
                }
            }
            Verb::ShootPlayers {
                range,
                ms,
                gap_ms,
                chase_team,
            } => {
                let order = AimOrder::Players {
                    range: *range,
                    gap_ms: *gap_ms,
                    chase_team: *chase_team,
                };
                let a = aim_state_order(order, now);
                let done = now.duration_since(a.since) >= Duration::from_millis(*ms);
                // CLI-2001: the chase runs (sprints) at the target the aim chose last frame, up to arm's length
                if chase_team.is_some() {
                    if let Here::Game { out, .. } = here {
                        let run = !done
                            && match (aim_state().chase, own_position()) {
                                (Some(to), Some(pos)) => walk_toward(pos, [to[0], to[2]], CHASE_WITHIN).is_some(),
                                _ => false,
                            };
                        out.push(DeviceInput::Action(Action::Forward, run));
                        out.push(DeviceInput::Action(Action::Sprint, run));
                    }
                }
                if done {
                    set_aim_order(None);
                    Outcome::Done
                } else {
                    Outcome::Wait(players_wait_line(&aim_state(), *chase_team))
                }
            }
            Verb::ShootAt { at, ms } => {
                let a = aim_state_order(AimOrder::Point(*at), now);
                if now.duration_since(a.since) >= Duration::from_millis(*ms) {
                    set_aim_order(None);
                    Outcome::Done
                } else {
                    Outcome::Wait(format!("firing at ({:.0}, {:.0}, {:.0})", at[0], at[1], at[2]))
                }
            }
            Verb::WalkTo {
                x,
                z,
                within,
                sprint,
                jump,
                jump_within,
            } => {
                let Here::Game { view, out } = here else {
                    return Outcome::Wait("the match".into());
                };
                let Some(pos) = own_position() else {
                    return Outcome::Wait("the own body's place".into());
                };
                let keys: &[Action] = if *sprint {
                    &[Action::Forward, Action::Sprint]
                } else {
                    &[Action::Forward]
                };
                match walk_toward(pos, [*x, *z], *within) {
                    None => {
                        for a in keys {
                            out.push(DeviceInput::Action(*a, false));
                        }
                        if *jump || jump_within.is_some() {
                            out.push(DeviceInput::Action(Action::Jump, false));
                        }
                        Outcome::Done
                    }
                    Some(yaw) => {
                        view.yaw = yaw;
                        for a in keys {
                            out.push(DeviceInput::Action(*a, true));
                        }
                        if *jump {
                            let phase = now.duration_since(self.started).as_millis() as u64 / WALK_JUMP_MS;
                            out.push(DeviceInput::Action(Action::Jump, phase.is_multiple_of(2)));
                        } else if let Some(d) = jump_within {
                            let left = (pos[0] - x).hypot(pos[2] - z);
                            out.push(DeviceInput::Action(Action::Jump, run_jump_held(left, *d)));
                        }
                        Outcome::Wait(format!(
                            "own body at ({:.0}, {:.0}), {:.0} units from ({x}, {z})",
                            pos[0],
                            pos[2],
                            (pos[0] - x).hypot(pos[2] - z)
                        ))
                    }
                }
            }
            Verb::GoTo { at, within, sprint } => {
                let Here::Game { view, out } = here else {
                    return Outcome::Wait("the match".into());
                };
                let Some(pos) = own_position() else {
                    return Outcome::Wait("the own body's place".into());
                };
                let keys: &[Action] = if *sprint {
                    &[Action::Forward, Action::Sprint]
                } else {
                    &[Action::Forward]
                };
                let release = |out: &mut Vec<DeviceInput>| {
                    for a in keys {
                        out.push(DeviceInput::Action(*a, false));
                    }
                };
                match go_toward(pos, *at, *within, now) {
                    Err(why) => {
                        release(out);
                        Outcome::Fail(why)
                    }
                    Ok(None) => {
                        release(out);
                        Outcome::Done
                    }
                    Ok(Some((yaw, left))) => {
                        view.yaw = yaw;
                        for a in keys {
                            out.push(DeviceInput::Action(*a, true));
                        }
                        Outcome::Wait(format!(
                            "own body at ({:.0}, {:.0}, {:.0}), {left} waypoint(s) to ({:.0}, {:.0}, {:.0})",
                            pos[0], pos[1], pos[2], at[0], at[1], at[2]
                        ))
                    }
                }
            }
            Verb::PlaceAt { at, yaw } => {
                if !matches!(here, Here::Game { .. }) {
                    return Outcome::Wait("the match".into());
                }
                let Some(key) = std::env::var("DC_PLACE_KEY").ok().filter(|k| !k.trim().is_empty()) else {
                    return Outcome::Fail(
                        "place needs DC_PLACE_KEY (the key of the server's -place keyed=)".into(),
                    );
                };
                let pos = own_position();
                if let Some(p) = pos {
                    if place_reached(p, *at) && self.place_sent.is_some_and(|(a, _)| a == *at) {
                        self.place_sent = None;
                        return Outcome::Done;
                    }
                }
                // DC-DEFAULT: CLI-1998 (proposed) asked again every PLACE_RETRY while the body is not there (a
                // request while dead is dropped by the server)
                let due = self
                    .place_sent
                    .is_none_or(|(a, t)| a != *at || now.duration_since(t) >= PLACE_RETRY);
                if due {
                    self.console.push_back(place_line(key.trim(), *at, *yaw));
                    self.place_sent = Some((*at, now));
                    events::emit("place_request", json!({ "at": at, "yaw": yaw, "id": s.id }));
                }
                Outcome::Wait(format!(
                    "placement at ({:.0}, {:.0}, {:.0}) asked; own body at {}",
                    at[0],
                    at[1],
                    at[2],
                    pos.map_or("unknown".into(), |p| format!("({:.0}, {:.0}, {:.0})", p[0], p[1], p[2]))
                ))
            }
            Verb::Shot(name) => {
                self.shots.push_back(name.clone());
                Outcome::Done
            }
            Verb::Burst {
                name,
                count,
                gap_ms,
            } => {
                for k in 0..*count {
                    self.schedule(
                        now + Duration::from_millis(*gap_ms * k as u64),
                        Timed::Shot(format!("{name}_{k:02}")),
                    );
                }
                self.flush_now(here, now);
                Outcome::Done
            }
            Verb::Mark(label) => {
                events::emit("mark", json!({ "label": label, "id": s.id }));
                Outcome::Done
            }
            Verb::Expect(Expect::Screen(want)) => {
                let screen = here.screen();
                if *want == screen {
                    Outcome::Done
                } else {
                    Outcome::Wait(format!("expected screen {want}, the screen is {screen}"))
                }
            }
            Verb::Expect(Expect::Event {
                ev,
                fields,
                min,
                from_run,
            }) => {
                let seen = events::since(if *from_run { 0 } else { self.prev_start_seq });
                let same: Vec<&events::Event> = seen.iter().filter(|e| e.ev == *ev).collect();
                if same
                    .iter()
                    .any(|e| e.matches(ev, fields) && meets_min(e, min))
                {
                    return Outcome::Done;
                }
                let last = same
                    .last()
                    .map(|e| Value::Object(e.body.clone()).to_string());
                let why = match last {
                    Some(b) => format!(
                        "expected {ev} {} {}; last {ev}: {b}",
                        Value::Object(fields.clone()),
                        Value::Object(min.clone())
                    ),
                    None => format!("expected {ev} {}; none seen", Value::Object(fields.clone())),
                };
                // a click's event is written by the click itself: no reason to wait for a better one
                if ev == "click" && !same.is_empty() {
                    return Outcome::Fail(why);
                }
                Outcome::Wait(why)
            }
            Verb::Leave => {
                self.leave = true;
                Outcome::Done
            }
            Verb::Quit => {
                self.quit = true;
                Outcome::Done
            }
        }
    }

    /// The inputs of a just scheduled sequence that are due now (fire's first press, a burst's first shot).
    fn flush_now(&mut self, here: &mut Here, now: Instant) {
        while self.timed.front().is_some_and(|(t, _)| *t <= now) {
            let Some((_, x)) = self.timed.pop_front() else {
                break;
            };
            match (x, &mut *here) {
                (Timed::Shot(n), _) => self.shots.push_back(n),
                (Timed::Device(d), Here::Game { out, .. }) => out.push(d),
                (Timed::Device(_), Here::Menu(_)) => {}
            }
        }
    }

    fn hold(&mut self, here: &mut Here, now: Instant, actions: &[Action], ms: u64) {
        if let Here::Game { out, .. } = here {
            for a in actions {
                out.push(DeviceInput::Action(*a, true));
                self.schedule(
                    now + Duration::from_millis(ms),
                    Timed::Device(DeviceInput::Action(*a, false)),
                );
            }
        }
    }

    /// A click or a hover on a menu widget or point.
    fn pointer(&mut self, menu: &mut Menu, t: &Target, click: bool, require: bool) -> Outcome {
        let (at, label, enabled) = match t {
            Target::Point(p) => {
                let hit = menu.sheet().hit(*p);
                let name = hit.map_or_else(|| "none".into(), |i| widget_name(menu, i));
                (*p, name, hit.is_none_or(|i| menu.sheet().parts[i].enabled))
            }
            Target::Widget(w) => match resolve(menu, w) {
                Resolved::OtherScreen(s) => {
                    return Outcome::Wait(format!(
                        "screen {s} for {w} (now {})",
                        menu.screen_name()
                    ))
                }
                Resolved::NoRect { command, why } => {
                    if self.strict || command.is_none() || !click {
                        return Outcome::Fail(format!("{w}: {why}"));
                    }
                    // not strict: the command as the button would send it
                    let c = command.unwrap_or_default();
                    let before = probe(menu);
                    menu.input(MenuInput::Command(c));
                    let after = probe(menu);
                    let (body, handled) = click_body(menu, &before, &after, c);
                    events::emit(
                        "click",
                        merge(json!({ "widget": w, "via": "command", "command": c }), body),
                    );
                    if require && !handled {
                        return Outcome::Fail(format!(
                            "{w}: the command changed nothing (dead button)"
                        ));
                    }
                    return Outcome::Done;
                }
                Resolved::Popup { at, .. } => (at, w.clone(), true),
                Resolved::Part {
                    part, at, enabled, ..
                } => {
                    if menu.popup().is_some() {
                        let why = format!("{w}: a box is open over the screen");
                        if self.strict {
                            return Outcome::Fail(why);
                        }
                    }
                    let hit = menu.sheet().hit(at);
                    if hit != Some(part) && self.strict {
                        let other = hit.map_or_else(|| "nothing".into(), |i| widget_name(menu, i));
                        return Outcome::Fail(format!(
                            "{w}: the hit-test at ({:.0}, {:.0}) finds {other}",
                            at[0], at[1]
                        ));
                    }
                    (at, w.clone(), enabled)
                }
            },
        };
        if click {
            let handled = click_at(menu, at, &label, enabled);
            if require && !handled {
                return Outcome::Fail(format!(
                    "{label}: the click changed nothing (dead button{})",
                    if enabled { "" } else { ", drawn disabled" }
                ));
            }
        } else {
            let before = menu.sheet().hit(at);
            menu.input(MenuInput::Move(at));
            LAST_HOVER.with(|c| c.set(None));
            hover_event(menu, at, before.or(menu.sheet().hit(at)));
        }
        Outcome::Done
    }

    /// The next shot to save (its name).
    pub fn take_shot(&mut self) -> Option<String> {
        self.shots.pop_front()
    }
}

/// The waiting room has `n` members or more and every member but the own is ready.
fn room_ready(m: &Menu, n: usize) -> bool {
    let d = &m.data;
    let me = d.profile.my_id;
    m.screen_name() == "room"
        && d.members.len() >= n
        && d.members
            .iter()
            .filter(|(id, _)| **id != me)
            .all(|(_, x)| x.state == 1)
}

thread_local! {
    static LAST_ROOM: std::cell::RefCell<Option<(usize, usize, bool)>> = const { std::cell::RefCell::new(None) };
}

/// A `room` event when the waiting room's member count, ready count or host changed.
fn room_event(m: &Menu) {
    if m.screen_name() != "room" {
        LAST_ROOM.with(|c| c.replace(None));
        return;
    }
    let d = &m.data;
    let ready = d.members.values().filter(|x| x.state == 1).count();
    let now = (d.members.len(), ready, d.host());
    if LAST_ROOM.with(|c| c.replace(Some(now))) != Some(now) {
        events::emit(
            "room",
            json!({ "members": now.0, "ready": now.1, "host": now.2,
                    "others_ready": room_ready(m, 1) }),
        );
    }
}

fn meets_min(e: &events::Event, min: &Map<String, Value>) -> bool {
    min.iter().all(
        |(k, v)| match (e.body.get(k).and_then(Value::as_f64), v.as_f64()) {
            (Some(a), Some(b)) => a >= b,
            _ => false,
        },
    )
}

fn menu_key_named(k: &str) -> Option<MenuKey> {
    Some(match k {
        "enter" | "return" => MenuKey::Enter,
        "escape" | "esc" => MenuKey::Escape,
        "tab" => MenuKey::Tab,
        "backtab" | "shift+tab" => MenuKey::BackTab,
        "backspace" => MenuKey::Backspace,
        "space" => MenuKey::Space,
        "up" => MenuKey::Up,
        "down" => MenuKey::Down,
        "f2" => MenuKey::F2,
        "f3" => MenuKey::F3,
        _ => return None,
    })
}

enum GameKey {
    Hold(Action),
    Press(Vec<DeviceInput>),
    /// A key the match's chat box takes (Enter opens or sends, Escape closes, Backspace edits).
    Chat(crate::hud::chat::ChatPress),
    /// CLI-1953: the world map key (the window opens or closes the map).
    Map,
    /// CLI-1979: the score key, held for the step's `hold_ms` (the window's Tab).
    Board,
}

/// The game keys by name (the window's key map: [`crate::window`]'s `action_for` / weapon / shell keys).
fn game_key_named(k: &str) -> Option<GameKey> {
    use GameKey::*;
    Some(match k {
        "w" | "forward" => Hold(Action::Forward),
        "s" | "back" => Hold(Action::Back),
        "a" | "left" => Hold(Action::Left),
        "d" | "right" => Hold(Action::Right),
        "space" | "jump" => Hold(Action::Jump),
        "ctrl" | "c" | "crouch" => Hold(Action::Crouch),
        "shift" | "sprint" => Hold(Action::Sprint),
        "alt" | "walk" => Hold(Action::Walk),
        "capslock" => Hold(Action::RunLock),
        "q" => Hold(Action::StrafeMod),
        "z" | "zoom" => Hold(Action::Zoom),
        // the number keys are class keys (cshell+0x22e530); the `slot` verb still names a slot
        "1" | "2" | "3" | "4" | "5" | "6" => Press(vec![DeviceInput::Shell(ShellKey::ClassKey(
            k.as_bytes()[0] - b'1',
        ))]),
        "r" | "reload" => Press(vec![DeviceInput::Reload]),
        "i" | "inspect" => Press(vec![DeviceInput::Inspect]),
        "ping" => Press(vec![DeviceInput::Ping]),
        "m" | "map" => Map,
        "tab" | "score" => Board,
        "e" | "use" => Press(vec![DeviceInput::Use]),
        "enter" => Chat(crate::hud::chat::ChatPress::Enter),
        "escape" => Chat(crate::hud::chat::ChatPress::Escape),
        "backspace" => Chat(crate::hud::chat::ChatPress::Backspace),
        "f10" => Press(vec![DeviceInput::Shell(ShellKey::LeaveBox)]),
        _ => return None,
    })
}

// ----------------------------------------------------------------------------------------------- process-wide

/// Settings of the run (`--shot-dir`, `--no-activate`).
#[derive(Debug, Clone, Default)]
pub struct StepConfig {
    pub shot_dir: Option<PathBuf>,
    pub no_activate: bool,
}

static CONFIG: OnceLock<StepConfig> = OnceLock::new();
/// The own body's place in the match (set by the match loops every frame; `None` outside a match).
static OWN_POS: Mutex<Option<[f32; 3]>> = Mutex::new(None);

/// The match loops tell the steps where the own body stands (for `walk_to`); `None` when the match ended.
pub fn set_own_position(p: Option<[f32; 3]>) {
    *OWN_POS.lock().unwrap_or_else(|e| e.into_inner()) = p;
}

fn own_position() -> Option<[f32; 3]> {
    *OWN_POS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The pickups in the match (object id and place; set by the match loops every frame, for `collect`).
static PICKUPS: Mutex<Vec<(u16, [f32; 3])>> = Mutex::new(Vec::new());
/// The pickup `collect` walks to and since when; the ones it left (still there after `per_target` s).
type CollectState = (Option<(u16, Instant)>, Vec<u16>);
static COLLECT: Mutex<CollectState> = Mutex::new((None, Vec::new()));

/// The match loops tell the steps where the pickups lie (for `collect`).
pub fn set_pickups(p: Vec<(u16, [f32; 3])>) {
    *PICKUPS.lock().unwrap_or_else(|e| e.into_inner()) = p;
}

/// One frame of `collect` (CLI-1980): the yaw toward the nearest pickup within `range` (flat, and within 200 units in
/// height) of `pos` that was not left, and its place; `None` when none is left (the verb's memory is cleared).
fn collect_toward(
    pos: [f32; 3],
    range: f32,
    per_target: f32,
    now: Instant,
) -> Option<(f32, [f32; 3])> {
    let pickups = PICKUPS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut c = COLLECT.lock().unwrap_or_else(|e| e.into_inner());
    let d = |p: [f32; 3]| (p[0] - pos[0]).hypot(p[2] - pos[2]);
    let best = pickups
        .iter()
        .filter(|(o, p)| !c.1.contains(o) && d(*p) <= range && (p[1] - pos[1]).abs() < 200.0)
        .min_by(|a, b| d(a.1).total_cmp(&d(b.1)))
        .copied();
    let Some((obj, at)) = best else {
        *c = (None, Vec::new());
        return None;
    };
    match c.0 {
        Some((o, since)) if o == obj => {
            if now.duration_since(since).as_secs_f32() > per_target {
                c.1.push(obj);
                c.0 = None;
            }
        }
        _ => c.0 = Some((obj, now)),
    }
    Some(((at[0] - pos[0]).atan2(at[2] - pos[2]), at))
}

/// `walk_to`: the yaw from the body at `pos` toward the flat point `to` (x, z), or `None` when the body is within
/// `within` units of it (flat distance). The yaw is the client's own: forward = (sin yaw, cos yaw) over x, z.
pub fn walk_toward(pos: [f32; 3], to: [f32; 2], within: f32) -> Option<f32> {
    let (dx, dz) = (to[0] - pos[0], to[1] - pos[2]);
    if dx.hypot(dz) <= within {
        return None;
    }
    Some(dx.atan2(dz))
}

/// The world the test pilot's `go_to` plans its way over (set at the match start when a step file runs).
static NAV_WORLD: Mutex<Option<std::sync::Arc<dc_sim::CollisionWorld>>> = Mutex::new(None);

/// The way of the running `go_to`: its goal, its waypoints, the next one, and the last progress (place, time).
struct GoRoute {
    goal: [f32; 3],
    points: Vec<[f32; 3]>,
    next: usize,
    best: f32,
    since: Instant,
}

static GO_ROUTE: Mutex<Option<GoRoute>> = Mutex::new(None);

/// The half extents of the body the test pilot's way is planned for (a standing player).
const GO_BODY: [f32; 3] = [14.0, 49.0, 14.0];
/// A waypoint counts as reached within this flat distance.
const GO_WAYPOINT_WITHIN: f32 = 24.0;
/// No progress toward the next waypoint for this long plans the way again from the body's place.
const GO_REPLAN: Duration = Duration::from_secs(4);

/// Installs the world `go_to` plans over; `make` runs only while a step file drives the run.
pub fn set_nav_world(make: impl FnOnce() -> Option<std::sync::Arc<dc_sim::CollisionWorld>>) {
    let w = if active() { make() } else { None };
    *NAV_WORLD.lock().unwrap_or_else(|e| e.into_inner()) = w;
    *GO_ROUTE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The way over the world's walkable grid from `from` to `to` (`None`: no world, or no way).
fn plan_way(from: [f32; 3], to: [f32; 3]) -> Option<Vec<[f32; 3]>> {
    let world = NAV_WORLD.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    let mut nav = dc_nav::NavGrid::new(world, GO_BODY);
    nav.seed(from);
    for _ in 0..400 {
        if nav.expand_between(20_000, from, to) == 0 {
            break;
        }
    }
    nav.path(from, to)
}

/// One frame of `go_to`: `Ok(None)` at the goal, `Ok(Some((yaw, waypoints left)))` while walking, `Err` when no way
/// is found.
fn go_toward(
    pos: [f32; 3],
    goal: [f32; 3],
    within: f32,
    now: Instant,
) -> Result<Option<(f32, usize)>, String> {
    let mut g = GO_ROUTE.lock().unwrap_or_else(|e| e.into_inner());
    if (goal[0] - pos[0]).hypot(goal[2] - pos[2]) <= within && (goal[1] - pos[1]).abs() < 120.0 {
        *g = None;
        return Ok(None);
    }
    let stale = g.as_ref().is_none_or(|r| {
        r.goal != goal || r.next >= r.points.len() || now.duration_since(r.since) > GO_REPLAN
    });
    if stale {
        let mut points = plan_way(pos, goal)
            .ok_or_else(|| format!("no way from ({:.0}, {:.0}, {:.0})", pos[0], pos[1], pos[2]))?;
        points.push(goal);
        let best = (points[0][0] - pos[0]).hypot(points[0][2] - pos[2]);
        *g = Some(GoRoute {
            goal,
            points,
            next: 0,
            best,
            since: now,
        });
    }
    let r = g.as_mut().expect("a way");
    loop {
        let wp = r.points[r.next];
        let d = (wp[0] - pos[0]).hypot(wp[2] - pos[2]);
        let last = r.next + 1 == r.points.len();
        if !last && d <= GO_WAYPOINT_WITHIN {
            r.next += 1;
            r.best = f32::MAX;
            r.since = now;
            continue;
        }
        if d < r.best - 4.0 {
            r.best = d;
            r.since = now;
        }
        return Ok(Some(((wp[0] - pos[0]).atan2(wp[2] - pos[2]), r.points.len() - r.next)));
    }
}

/// What the test pilot's aim does (`clear_ai`, `shoot_at`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum AimOrder {
    Ai { range: f32, per_target: f32 },
    Point([f32; 3]),
    Players {
        range: f32,
        gap_ms: u64,
        chase_team: Option<u8>,
    },
}

/// The wait line of `shoot_players`: whether a target is in range and, with `chase_team`, whether the chase runs or
/// why not (the own team is not the chase team: Quarantine's infected are team 2, the humans team 1). A player the
/// server's visibility culling keeps from this client is not known to it: no target (proof runs that need the chase
/// across a map run the server with `-visibility off`).
// DC-DEFAULT: CLI-2006 (proposed; test pilot)
fn players_wait_line(a: &AimState, chase_team: Option<u8>) -> String {
    let team = a.own_team.map_or("none".to_string(), |t| t.to_string());
    match (a.target, chase_team) {
        (false, _) => format!("no enemy player in range (own team {team})"),
        (true, None) => "aiming at the nearest enemy player".into(),
        (true, Some(_)) if a.chase.is_some() => "chasing the nearest enemy player".into(),
        (true, Some(t)) => format!("aiming at the nearest enemy player; no chase: own team {team}, chase team {t}"),
    }
}

/// The chase of `shoot_players` stops this close (flat) to its target: inside a claw's reach.
// DC-DEFAULT: CLI-2001
const CHASE_WITHIN: f32 = 40.0;
/// CLI-2006: farther than this (flat) from its target the chase follows a way over the walkable grid (as `go_to`)
/// with the view along the way; within it, it runs straight at the target with the view on it.
const CHASE_DIRECT: f32 = 250.0;
/// CLI-2006: the chase plans a new way when its target has moved this far from the way's end.
const CHASE_REGOAL: f32 = 200.0;

#[derive(Debug, Clone, Default)]
struct AimState {
    order: Option<AimOrder>,
    since: Option<Instant>,
    /// When an AI was last in range (`clear_ai`).
    seen: Option<Instant>,
    /// The AI fired at now and since when; the ones left (fired at for `per_target` s without effect).
    current: Option<(u16, Instant)>,
    left: Vec<u16>,
    fire: bool,
    /// The last press of a `shoot_players` order with a gap.
    last_press: Option<Instant>,
    /// The target a chasing `shoot_players` runs at (its own team is the order's `chase_team`).
    chase: Option<[f32; 3]>,
    /// `shoot_players`: the own team and whether a target was in range on the last frame (the step's wait line
    /// names both, so a chase that never runs says why; CLI-2006).
    own_team: Option<u8>,
    target: bool,
    /// The place the chase's way over the walkable grid leads to (the target's place when it was planned; a new way
    /// is planned when the target has moved [`CHASE_REGOAL`] from it; CLI-2006).
    chase_goal: Option<[f32; 3]>,
    /// When the chase last found no way (it runs straight until [`GO_REPLAN`] has passed, not planning every frame).
    chase_no_way: Option<Instant>,
}

/// What `run` reads of the aim.
struct AimView {
    since: Instant,
    seen: Option<Instant>,
    left: usize,
}

static AIM: Mutex<AimState> = Mutex::new(AimState {
    order: None,
    since: None,
    seen: None,
    current: None,
    left: Vec::new(),
    fire: false,
    last_press: None,
    chase: None,
    own_team: None,
    target: false,
    chase_goal: None,
    chase_no_way: None,
});

fn aim_state() -> MutexGuard<'static, AimState> {
    AIM.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sets the order (a new one starts its clock) and returns the state.
fn aim_state_order(order: AimOrder, now: Instant) -> AimView {
    let mut a = aim_state();
    if a.order != Some(order) {
        *a = AimState {
            order: Some(order),
            since: Some(now),
            ..AimState::default()
        };
    }
    AimView {
        since: a.since.unwrap_or(now),
        seen: a.seen,
        left: a.left.len(),
    }
}

fn set_aim_order(order: Option<AimOrder>) {
    let mut a = aim_state();
    *a = AimState {
        order,
        ..AimState::default()
    };
}

/// The aim of the test pilot for one frame: the view toward the order's target and whether to fire.
fn pilot_aim(
    eye: [f32; 3],
    remotes: &[crate::world::RemoteBody],
    own_team: Option<u8>,
    view: &mut ViewAngles,
    now: Instant,
) {
    let mut a = aim_state();
    a.fire = false;
    match a.order {
        None => {}
        Some(AimOrder::Point(p)) => {
            *view = crate::input::ShootTest::look_at(eye, p);
            a.fire = true;
        }
        Some(AimOrder::Players {
            range,
            gap_ms,
            chase_team,
        }) => {
            let d = |p: [f32; 3]| {
                ((p[0] - eye[0]).powi(2) + (p[1] - eye[1]).powi(2) + (p[2] - eye[2]).powi(2)).sqrt()
            };
            let best = remotes
                .iter()
                .filter(|r| r.pid != crate::net::NPC_PID)
                .filter(|r| own_team.is_none_or(|t| r.team != t))
                .filter(|r| r.pos.iter().all(|c| c.is_finite()) && d(r.pos) <= range)
                .min_by(|x, y| d(x.pos).total_cmp(&d(y.pos)))
                .map(|r| [r.pos[0], r.pos[1] + 0.3 * r.half[1], r.pos[2]]);
            a.chase = best.filter(|_| chase_team.is_some_and(|t| own_team == Some(t)));
            a.own_team = own_team;
            a.target = best.is_some();
            // CLI-2006: a far chase target is reached by the walkable grid's way, the view along it, no fire
            if let (Some(to), Some(pos)) = (a.chase, own_position()) {
                let resting = a
                    .chase_no_way
                    .is_some_and(|t| now.duration_since(t) < GO_REPLAN);
                if !resting && (to[0] - pos[0]).hypot(to[2] - pos[2]) > CHASE_DIRECT {
                    let goal = match a.chase_goal {
                        Some(g) if (g[0] - to[0]).hypot(g[2] - to[2]) <= CHASE_REGOAL => g,
                        _ => to,
                    };
                    a.chase_goal = Some(goal);
                    match go_toward(pos, goal, CHASE_WITHIN, now) {
                        Ok(Some((yaw, _))) => {
                            view.yaw = crate::look::wrap_angle(yaw);
                            view.pitch = 0.0;
                            return;
                        }
                        Err(_) => a.chase_no_way = Some(now),
                        Ok(None) => {}
                    }
                }
            }
            if let Some(to) = best {
                *view = crate::input::ShootTest::look_at(eye, to);
                let due = gap_ms == 0
                    || a
                        .last_press
                        .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(gap_ms));
                if due {
                    a.fire = true;
                    a.last_press = Some(now);
                }
            }
        }
        Some(AimOrder::Ai { range, per_target }) => {
            let d = |p: [f32; 3]| {
                ((p[0] - eye[0]).powi(2) + (p[1] - eye[1]).powi(2) + (p[2] - eye[2]).powi(2)).sqrt()
            };
            let best = remotes
                .iter()
                .filter(|r| r.pid == crate::net::NPC_PID)
                .filter(|r| own_team.is_none_or(|t| r.team != t))
                .filter(|r| r.pos.iter().all(|c| c.is_finite()) && d(r.pos) <= range)
                .filter(|r| !a.left.contains(&r.obj))
                .min_by(|x, y| d(x.pos).total_cmp(&d(y.pos)))
                .map(|r| (r.obj, [r.pos[0], r.pos[1] + 0.5 * r.half[1], r.pos[2]]));
            match best {
                None => a.current = None,
                Some((obj, to)) => {
                    a.seen = Some(now);
                    match a.current {
                        Some((o, at)) if o == obj => {
                            if now.duration_since(at).as_secs_f32() > per_target {
                                a.left.push(obj);
                                a.current = None;
                                return;
                            }
                        }
                        _ => a.current = Some((obj, now)),
                    }
                    *view = crate::input::ShootTest::look_at(eye, to);
                    a.fire = true;
                }
            }
        }
    }
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static RUNNER: Mutex<Option<StepRunner>> = Mutex::new(None);

fn runner() -> MutexGuard<'static, Option<StepRunner>> {
    RUNNER.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sets the run's settings (once; later calls are ignored).
pub fn configure(c: StepConfig) {
    let _ = CONFIG.set(c);
}

pub fn config() -> StepConfig {
    CONFIG.get().cloned().unwrap_or_default()
}

/// Installs the step runner of the run: the windows and the headless loops drive it from now on.
pub fn install(r: StepRunner) {
    *runner() = Some(r);
    ACTIVE.store(true, Ordering::Release);
}

/// A step file drives this run (no OS input is read, the cursor is never grabbed).
pub fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

/// One menu frame: the screen event, then the steps (when a step file drives the run).
pub fn menu_frame(menu: &mut Menu) {
    events::screen(menu.screen_name());
    if events::on() {
        room_event(menu);
    }
    if !active() {
        return;
    }
    if let Some(r) = runner().as_mut() {
        r.poll(&mut Here::Menu(menu));
    }
}

/// One game frame of the steps: the view may be set, device inputs come back in `out`.
pub fn game_frame(view: &mut ViewAngles, out: &mut Vec<DeviceInput>) {
    if !active() {
        return;
    }
    if let Some(r) = runner().as_mut() {
        r.poll(&mut Here::Game { view, out });
    }
}

/// CLI-1953: the world map key presses the game verbs made since the last call (the match window toggles its map).
pub fn take_map_presses() -> u32 {
    if !active() {
        return 0;
    }
    runner()
        .as_mut()
        .map(|r| std::mem::take(&mut r.map_presses))
        .unwrap_or(0)
}

/// CLI-1979: half the period of a `walk_to` step's jump presses (pressed for this long, then let go as long).
pub const WALK_JUMP_MS: u64 = 250;

/// CLI-1997: the width of a `walk_to` step's running-jump band (the key is held while the point is between
/// `jump_within` and this much less away: about an eighth of a second at a sprint; the body lands far past it).
// DC-DEFAULT: CLI-1997 (proposed) 60 units
pub const RUN_JUMP_BAND: f32 = 60.0;

/// CLI-1997: whether a `walk_to` step with `jump_within` holds the jump key with the point `left` units away.
pub fn run_jump_held(left: f32, jump_within: f32) -> bool {
    left <= jump_within && left > jump_within - RUN_JUMP_BAND
}

/// CLI-1979: a step holds the score key now (the match loops show the board as the window's Tab does).
pub fn board_held() -> bool {
    if !active() {
        return false;
    }
    runner()
        .as_ref()
        .and_then(|r| r.board_until)
        .is_some_and(|t| Instant::now() < t)
}

/// The chat-box presses the game verbs queued since the last call (the match window feeds them to its chat box).
pub fn take_chat() -> Vec<crate::hud::chat::ChatPress> {
    if !active() {
        return Vec::new();
    }
    runner()
        .as_mut()
        .map(|r| r.chat.drain(..).collect())
        .unwrap_or_default()
}

/// The next shot to save, when a step asked for one and a shot folder is set.
pub fn take_shot() -> Option<String> {
    if !active() {
        return None;
    }
    runner().as_mut().and_then(StepRunner::take_shot)
}

/// CLI-1998: the console lines the steps queued since the last call (the session sends them as `C2S_CONSOLE`).
pub fn take_console() -> Vec<String> {
    if !active() {
        return Vec::new();
    }
    runner()
        .as_mut()
        .map(|r| r.console.drain(..).collect())
        .unwrap_or_default()
}

/// CLI-1998: a `place` step asks again after this long while the body is not at the point.
pub const PLACE_RETRY: Duration = Duration::from_millis(1500);

/// CLI-1998: the server's keyed placement request (DSV-146 `place <KEY> x y z yaw`).
pub fn place_line(key: &str, at: [f32; 3], yaw: f32) -> String {
    format!("place {key} {} {} {} {}", at[0], at[1], at[2], yaw)
}

/// CLI-1998: the body stands at the asked point (flat 24 units, 80 up or down: the server puts the body's place
/// there and the body then settles on the floor).
pub fn place_reached(pos: [f32; 3], at: [f32; 3]) -> bool {
    (pos[0] - at[0]).hypot(pos[2] - at[2]) <= 24.0 && (pos[1] - at[1]).abs() <= 80.0
}

/// A step asked to end the run.
pub fn quit_requested() -> bool {
    active() && runner().as_ref().is_some_and(|r| r.quit)
}

/// A step asked to leave the match (taken once).
pub fn take_leave() -> bool {
    if !active() {
        return false;
    }
    runner()
        .as_mut()
        .is_some_and(|r| std::mem::take(&mut r.leave))
}

/// The game window or headless match should end now (quit or leave asked; a leave is taken).
pub fn end_game() -> bool {
    quit_requested() || take_leave()
}

/// `ok N, failed M` and the failed steps, once the run ended.
pub fn summary() -> Option<(usize, Vec<String>, bool)> {
    runner()
        .as_ref()
        .map(|r| (r.ok, r.failed.clone(), r.done()))
}

fn safe_name(n: &str) -> String {
    n.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Saves the shot `name` into the shot folder and writes its event (no folder: the event says so).
pub fn save_shot(name: &str, img: &dc_render::FrameImage) {
    let Some(dir) = config().shot_dir else {
        events::emit(
            "shot",
            json!({ "name": name, "path": null, "why": "no --shot-dir" }),
        );
        return;
    };
    if let Some(why) = unread_frame(img) {
        shot_failed(name, why);
        return;
    }
    let path = dir.join(format!("{}.png", safe_name(name)));
    let r = std::fs::create_dir_all(&dir)
        .map_err(|e| e.to_string())
        .and_then(|_| img.save_png(&path).map_err(|e| e.to_string()));
    match r {
        Ok(()) => events::emit(
            "shot",
            json!({ "name": name, "path": path.display().to_string(), "w": img.width, "h": img.height,
                    "screen": events::current_screen() }),
        ),
        Err(e) => events::emit("shot", json!({ "name": name, "path": null, "why": e })),
    };
}

/// Why a frame cannot be a shot: an image with no pixels (a frame the renderer did not read back) is refused, not
/// written as an empty PNG.
fn unread_frame(img: &dc_render::FrameImage) -> Option<&'static str> {
    (img.width == 0 || img.height == 0 || img.rgba.is_empty())
        .then_some("the frame was not read back (no pixels); no PNG written")
}

/// A shot that could not be read (the event says why).
pub fn shot_failed(name: &str, why: &str) {
    events::emit("shot", json!({ "name": name, "path": null, "why": why }));
}

/// Reads a texture back (the window's swapchain image before it is presented): the copy, the map and the row
/// unpacking of the headless read-back ([`dc_render::unpack_rows`]).
pub fn read_texture(
    ctx: &dc_render::GpuContext,
    texture: &wgpu::Texture,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> Result<dc_render::FrameImage, String> {
    let row = 4 * width;
    let padded =
        row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("steps shot read-back"),
        size: padded as u64 * height as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = ctx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("steps shot copy"),
        });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    ctx.queue.submit([enc.finish()]);
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = ctx.device.poll(wgpu::PollType::Wait);
    rx.recv()
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let data = slice.get_mapped_range();
    let bgra = matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    );
    let rgba = dc_render::unpack_rows(&data, width, height, padded, bgra);
    drop(data);
    buffer.unmap();
    Ok(dc_render::FrameImage {
        width,
        height,
        rgba,
    })
}

/// The game input of a run a step file drives: the steps' device inputs and view through the keyboard / mouse
/// state machine (no OS device is read).
pub struct StepInput {
    inner: KeyboardMouse,
    out: Vec<DeviceInput>,
}

impl StepInput {
    pub fn new(look: LookParams) -> StepInput {
        StepInput {
            inner: KeyboardMouse::new(look),
            out: Vec::new(),
        }
    }
}

impl InputSource for StepInput {
    fn frame(&mut self, view: &mut ViewAngles) {
        game_frame(view, &mut self.out);
        for d in self.out.drain(..) {
            self.inner.device(d);
        }
        self.inner.frame(view);
    }

    fn tick(&mut self, tick: u64, hz: u32, view: &mut ViewAngles) -> Commands {
        self.inner.tick(tick, hz, view)
    }

    fn weapon(&mut self) -> crate::arms::WeaponCommands {
        let mut w = self.inner.weapon();
        // the test pilot's aim holds the fire key while it has a target
        if aim_state().fire {
            w.fire = true;
        }
        w
    }

    fn aim(
        &mut self,
        eye: [f32; 3],
        remotes: &[crate::world::RemoteBody],
        own_team: Option<u8>,
        view: &mut ViewAngles,
    ) {
        pilot_aim(eye, remotes, own_team, view, Instant::now());
    }

    fn shell_keys(&mut self) -> Vec<ShellKey> {
        self.inner.shell_keys()
    }

    fn set_zoom_level(&mut self, z: u32) {
        self.inner.set_zoom_level(z);
    }

    fn set_sensitivity(&mut self, s: f32) {
        self.inner.set_sensitivity(s);
    }

    fn label(&self) -> &'static str {
        "steps"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_without_pixels_is_refused_as_a_shot() {
        let empty = dc_render::FrameImage {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
        assert!(unread_frame(&empty).is_some());
        let read = dc_render::FrameImage {
            width: 2,
            height: 1,
            rgba: vec![0; 8],
        };
        assert_eq!(unread_frame(&read), None);
    }

    #[test]
    fn a_step_file_parses_with_its_schedule_and_defaults() {
        let src = r#"
# login idle
{"do":"wait_screen","screen":"login","timeout":20}
{"do":"shot","name":"login","after":2}
// a click by widget and by point
{"do":"click","widget":"lobby.shop","on_screen":"lobby","id":"L8-shop"}
{"do":"click","x":512,"y":384,"at":3.5}
{"do":"expect","event":"click","match":{"handled":true}}
{"do":"expect","event":"dropdown","min":{"items":1},"within":3}
{"do":"burst","name":"enter","count":12,"gap_ms":40,"on_event":{"ev":"screen","name":"channels"}}
{"do":"fire","count":5}
{"do":"quit"}
"#;
        let s = parse(src).unwrap();
        assert_eq!(s.len(), 9);
        assert_eq!(s[0].verb, Verb::WaitScreen("login".into()));
        assert_eq!(s[0].timeout, 20.0);
        assert_eq!(s[0].when.after, DEFAULT_GAP_S);
        assert_eq!(s[1].when.after, 2.0);
        assert_eq!(s[2].id, "L8-shop");
        assert_eq!(s[2].when.on_screen.as_deref(), Some("lobby"));
        assert_eq!(s[3].verb, Verb::Click(Target::Point([512.0, 384.0])));
        assert_eq!(s[3].when.at, Some(3.5));
        assert_eq!(s[4].timeout, 2.0);
        assert_eq!(s[5].timeout, 3.0);
        let (ev, f) = s[6].when.on_event.clone().unwrap();
        assert_eq!(
            (ev.as_str(), f.get("name")),
            ("screen", Some(&json!("channels")))
        );
        assert_eq!(
            s[7].verb,
            Verb::Fire {
                count: 5,
                hold_ms: 60,
                gap_ms: 150
            }
        );
        assert_eq!(s[8].verb, Verb::Quit);
        assert_eq!(s[8].id, "L12");
    }

    #[test]
    fn bad_lines_name_their_line() {
        assert!(parse("{\"do\":\"fly\"}").unwrap_err().starts_with("line 1"));
        assert!(parse("\n{\"do\":\"click\"}")
            .unwrap_err()
            .starts_with("line 2"));
        assert!(parse("{\"do\":\"slot\",\"n\":7}").is_err());
        assert!(parse("[1]").is_err());
    }

    #[test]
    fn aliases_name_the_rom_commands_per_screen() {
        assert_eq!(alias_command("lobby", "shop"), Some(61));
        assert_eq!(alias_command("room", "shop"), Some(61));
        assert_eq!(alias_command("servers", "shop"), None);
        assert_eq!(alias_command("channels", "back"), Some(10001));
        assert_eq!(alias_command("lobby", "change_server"), Some(67));
        assert_eq!(alias_command("channels", "help"), Some(302));
        assert_eq!(alias_command("login", "help"), None);
    }

    #[test]
    fn game_steps_hold_and_release_on_time() {
        let steps = parse(
            "{\"do\":\"sprint\",\"ms\":0,\"after\":0}\n{\"do\":\"fire\",\"count\":2,\"hold_ms\":0,\"gap_ms\":0,\"after\":0}\n{\"do\":\"look\",\"yaw\":90,\"pitch\":-10,\"after\":0}\n{\"do\":\"leave\",\"after\":0}",
        )
        .unwrap();
        let mut r = StepRunner::new(steps, true);
        let mut view = ViewAngles::default();
        let mut got = Vec::new();
        for _ in 0..12 {
            let mut out = Vec::new();
            r.poll(&mut Here::Game {
                view: &mut view,
                out: &mut out,
            });
            got.extend(out);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            got,
            vec![
                DeviceInput::Action(Action::Forward, true),
                DeviceInput::Action(Action::Sprint, true),
                DeviceInput::Action(Action::Forward, false),
                DeviceInput::Action(Action::Sprint, false),
                DeviceInput::Fire(true),
                DeviceInput::Fire(false),
                DeviceInput::Fire(true),
                DeviceInput::Fire(false),
            ]
        );
        assert!((view.yaw - 90f32.to_radians()).abs() < 1e-6);
        assert!((view.pitch + 10f32.to_radians()).abs() < 1e-6);
        assert!(r.leave);
        assert_eq!(r.ok, 4);
        assert!(r.done());
    }

    /// CLI-1976: the test pilot's aim: the nearest AI of another team in range, an AI left after `per_target`, a point.
    /// The pilot aim is one state for the process: the tests that drive it take turns.
    static AIM_TEST: Mutex<()> = Mutex::new(());

    #[test]
    fn the_pilot_aims_at_the_nearest_ai_and_at_a_point() {
        let _turn = AIM_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let s = parse(
            r#"{"do":"clear_ai","range":800,"quiet":2}
{"do":"shoot_at","x":1,"y":2,"z":3,"ms":500}"#,
        )
        .unwrap();
        assert_eq!(
            s[0].verb,
            Verb::ClearAi {
                range: 800.0,
                quiet: 2.0,
                per_target: 6.0
            }
        );
        assert_eq!(
            s[1].verb,
            Verb::ShootAt {
                at: [1.0, 2.0, 3.0],
                ms: 500
            }
        );
        let body = |obj: u16, pid: u8, team: u8, pos: [f32; 3]| crate::world::RemoteBody {
            obj,
            pid,
            name: String::new(),
            team,
            pos,
            half: [15.0, 50.0, 15.0],
            yaw: None,
            look: None,
        };
        let remotes = [
            body(1, crate::net::NPC_PID, 2, [0.0, 0.0, 300.0]),
            body(2, crate::net::NPC_PID, 1, [0.0, 0.0, 100.0]),
            body(3, 4, 2, [0.0, 0.0, 50.0]),
            body(4, crate::net::NPC_PID, 2, [0.0, 0.0, 2000.0]),
        ];
        let t0 = Instant::now();
        set_aim_order(None);
        let v = aim_state_order(
            AimOrder::Ai {
                range: 800.0,
                per_target: 1.0,
            },
            t0,
        );
        assert!(v.seen.is_none());
        let mut view = ViewAngles::default();
        pilot_aim([0.0, 0.0, 0.0], &remotes, Some(1), &mut view, t0);
        // the AI of the other team at 300 (the team mate AI, the player and the far AI are no target)
        assert_eq!(aim_state().current.map(|c| c.0), Some(1));
        assert!(aim_state().fire && view.yaw.abs() < 1e-3);
        // fired at longer than per_target: left
        pilot_aim([0.0, 0.0, 0.0], &remotes, Some(1), &mut view, t0 + Duration::from_secs(2));
        assert_eq!(aim_state().left, [1]);
        pilot_aim([0.0, 0.0, 0.0], &remotes, Some(1), &mut view, t0 + Duration::from_secs(3));
        assert!(!aim_state().fire, "nothing left to aim at");
        // a point
        set_aim_order(Some(AimOrder::Point([100.0, 0.0, 0.0])));
        pilot_aim([0.0, 0.0, 0.0], &[], None, &mut view, t0);
        assert!(aim_state().fire);
        assert!((view.yaw - std::f32::consts::FRAC_PI_2).abs() < 1e-3, "{}", view.yaw);
        set_aim_order(None);
    }

    #[test]
    fn shoot_players_and_go_to_parse_and_the_player_aim_presses_by_its_gap() {
        let s = parse(
            r#"{"do":"shoot_players","range":900,"ms":4000,"gap_ms":700}
{"do":"go_to","x":1,"y":2,"z":3,"within":30,"sprint":true}"#,
        )
        .unwrap();
        assert_eq!(
            s[0].verb,
            Verb::ShootPlayers {
                range: 900.0,
                ms: 4000,
                gap_ms: 700,
                chase_team: None
            }
        );
        assert_eq!(
            s[1].verb,
            Verb::GoTo {
                at: [1.0, 2.0, 3.0],
                within: 30.0,
                sprint: true
            }
        );
        assert!(parse("{\"do\":\"go_to\",\"x\":1,\"z\":2}").is_err());
        // no world installed: no way, the step fails at once
        assert!(go_toward([0.0, 0.0, 0.0], [500.0, 0.0, 0.0], 40.0, Instant::now()).is_err());
        assert_eq!(go_toward([0.0, 0.0, 0.0], [10.0, 0.0, 0.0], 40.0, Instant::now()), Ok(None));
    }

    /// CLI-1998: `place` parses (yaw 0 when left out, x y z needed), runs in the match, and its request is the
    /// server's keyed placement line (DSV-146 `place <KEY> x y z yaw`, read by `dc_dserver::game::place`).
    /// CLI-2001: `shoot_players` with `chase_team` chases only while the own team is that team (a pilot made the
    /// infected at the outbreak runs at the nearest human; the same step on a human pilot only shoots).
    #[test]
    fn shoot_players_chases_only_while_the_own_team_is_the_chase_team() {
        let _turn = AIM_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let s = parse(r#"{"do":"shoot_players","range":3000,"ms":60000,"chase_team":2}"#).unwrap();
        assert_eq!(
            s[0].verb,
            Verb::ShootPlayers {
                range: 3000.0,
                ms: 60000,
                gap_ms: 0,
                chase_team: Some(2)
            }
        );
        let human = crate::world::RemoteBody {
            obj: 7,
            pid: 3,
            name: String::new(),
            team: 1,
            pos: [0.0, 0.0, 400.0],
            half: [15.0, 50.0, 15.0],
            yaw: None,
            look: None,
        };
        let mut view = ViewAngles::default();
        let t0 = Instant::now();
        set_aim_order(Some(AimOrder::Players {
            range: 3000.0,
            gap_ms: 0,
            chase_team: Some(2),
        }));
        // own team 2 (infected): the human is the chase target
        pilot_aim([0.0, 0.0, 0.0], std::slice::from_ref(&human), Some(2), &mut view, t0);
        assert!(aim_state().fire);
        assert_eq!(aim_state().chase.map(|c| c[2]), Some(400.0));
        // the step runs at it until within reach
        assert!(walk_toward([0.0, 0.0, 0.0], [0.0, 400.0], CHASE_WITHIN).is_some());
        assert!(walk_toward([0.0, 0.0, 370.0], [0.0, 400.0], CHASE_WITHIN).is_none());
        assert_eq!(players_wait_line(&aim_state(), Some(2)), "chasing the nearest enemy player");
        // own team 3 (not the chase team): it shoots without a chase
        let mut other = human.clone();
        other.team = 1;
        pilot_aim([0.0, 0.0, 0.0], std::slice::from_ref(&other), Some(3), &mut view, t0);
        assert!(aim_state().fire);
        assert_eq!(aim_state().chase, None);
        // CLI-2006: the wait line says why no chase runs (a step file with the humans' team as the chase team)
        assert_eq!(
            players_wait_line(&aim_state(), Some(1)),
            "aiming at the nearest enemy player; no chase: own team 3, chase team 1"
        );
        pilot_aim([0.0, 0.0, 0.0], &[], Some(2), &mut view, t0);
        assert_eq!(players_wait_line(&aim_state(), Some(2)), "no enemy player in range (own team 2)");
        set_aim_order(None);
    }

    #[test]
    fn place_parses_and_writes_the_servers_request_line() {
        let s = parse(
            r#"{"do":"place","x":-1150,"y":482,"z":1575.5,"yaw":90}
{"do":"place","x":1,"y":2,"z":3}"#,
        )
        .unwrap();
        assert_eq!(
            s[0].verb,
            Verb::PlaceAt {
                at: [-1150.0, 482.0, 1575.5],
                yaw: 90.0
            }
        );
        assert_eq!(
            s[1].verb,
            Verb::PlaceAt {
                at: [1.0, 2.0, 3.0],
                yaw: 0.0
            }
        );
        assert_eq!(s[0].verb.name(), "place");
        assert!(matches!(s[0].verb.place(), Place::Game));
        assert!(parse("{\"do\":\"place\",\"x\":1,\"z\":2}").is_err());
        let line = place_line("k3y", [-1150.0, 482.0, 1575.5], 90.0);
        assert_eq!(line, "place k3y -1150 482 1575.5 90");
        let t: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(t.len(), 6, "the server reads exactly six words");
        assert_eq!(
            dc_dserver::game::place::parse_request(&line),
            Some(("k3y".to_string(), [-1150.0, 482.0, 1575.5], 90.0))
        );
        assert!(place_reached([-1140.0, 432.0, 1570.0], [-1150.0, 482.0, 1575.5]));
        assert!(!place_reached([-1100.0, 482.0, 1575.0], [-1150.0, 482.0, 1575.5]));
        assert!(!place_reached([-1150.0, 127.0, 1575.0], [-1150.0, 482.0, 1575.5]));
    }

    #[test]
    fn the_use_step_presses_and_lets_go_and_walk_to_parses() {
        let steps = parse(
            "{\"do\":\"use\",\"hold_ms\":0,\"after\":0}\n{\"do\":\"walk_to\",\"x\":10,\"z\":-20.5,\"within\":64,\"sprint\":true,\"timeout\":90}\n{\"do\":\"walk_to\",\"x\":1,\"z\":2}",
        )
        .unwrap();
        assert_eq!(steps[0].verb, Verb::Use { hold_ms: 0 });
        assert_eq!(
            steps[1].verb,
            Verb::WalkTo {
                x: 10.0,
                z: -20.5,
                within: 64.0,
                sprint: true,
                jump: false,
                jump_within: None
            }
        );
        assert_eq!(steps[1].timeout, 90.0);
        assert_eq!(
            steps[2].verb,
            Verb::WalkTo {
                x: 1.0,
                z: 2.0,
                within: 40.0,
                sprint: false,
                jump: false,
                jump_within: None
            }
        );
        assert!(parse("{\"do\":\"walk_to\",\"x\":1}").is_err());
        // CLI-1979: `jump: true` presses the jump key while walking
        let j = parse("{\"do\":\"walk_to\",\"x\":1,\"z\":2,\"jump\":true}").unwrap();
        assert!(matches!(j[0].verb, Verb::WalkTo { jump: true, .. }));
        // CLI-1997: `jump_within` holds the key once, in the band before the point
        let j = parse("{\"do\":\"walk_to\",\"x\":1,\"z\":2,\"jump_within\":200}").unwrap();
        assert!(matches!(j[0].verb, Verb::WalkTo { jump: false, jump_within: Some(w), .. } if w == 200.0));
        assert!(!run_jump_held(260.0, 200.0));
        assert!(run_jump_held(200.0, 200.0) && run_jump_held(150.0, 200.0));
        assert!(!run_jump_held(140.0, 200.0) && !run_jump_held(10.0, 200.0));
        // the use step alone: the key goes down, then up
        let mut r = StepRunner::new(steps[..1].to_vec(), true);
        let mut view = ViewAngles::default();
        let mut got = Vec::new();
        for _ in 0..6 {
            let mut out = Vec::new();
            r.poll(&mut Here::Game {
                view: &mut view,
                out: &mut out,
            });
            got.extend(out);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(got, vec![DeviceInput::Use, DeviceInput::UseUp]);
        assert!(r.done());
        // the walk's yaw: forward is (sin yaw, cos yaw) over x, z; near enough is the end
        let y = walk_toward([0.0, 5.0, 0.0], [100.0, 0.0], 40.0).unwrap();
        assert!((y - 90f32.to_radians()).abs() < 1e-5);
        let y = walk_toward([0.0, 5.0, 0.0], [0.0, -100.0], 40.0).unwrap();
        assert!((y.abs() - 180f32.to_radians()).abs() < 1e-5);
        assert_eq!(walk_toward([0.0, 5.0, 0.0], [30.0, 0.0], 40.0), None);
    }

    #[test]
    fn collect_walks_to_the_nearest_pickup_and_leaves_one_it_cannot_reach() {
        // CLI-1980
        let c = parse("{\"do\":\"collect\",\"range\":300,\"per_target\":1}").unwrap();
        assert_eq!(
            c[0].verb,
            Verb::Collect {
                range: 300.0,
                per_target: 1.0
            }
        );
        assert!(matches!(
            parse("{\"do\":\"collect\"}").unwrap()[0].verb,
            Verb::Collect { range: 600.0, .. }
        ));
        let t0 = Instant::now();
        // far, near, too high, out of range
        set_pickups(vec![
            (1, [200.0, 0.0, 0.0]),
            (2, [0.0, 0.0, 100.0]),
            (3, [0.0, 400.0, 50.0]),
            (4, [900.0, 0.0, 0.0]),
        ]);
        let (yaw, at) = collect_toward([0.0, 0.0, 0.0], 300.0, 1.0, t0).unwrap();
        assert_eq!(at, [0.0, 0.0, 100.0]);
        assert!(yaw.abs() < 1e-5, "forward is +z");
        // still there after `per_target`: left for the next one
        let later = t0 + Duration::from_millis(1500);
        let at = |t| collect_toward([0.0, 0.0, 0.0], 300.0, 1.0, t).map(|c| c.1);
        assert_eq!(at(later), Some([0.0, 0.0, 100.0]));
        assert_eq!(at(later), Some([200.0, 0.0, 0.0]));
        // taken: none left in range, the verb ends and forgets
        set_pickups(vec![(4, [900.0, 0.0, 0.0])]);
        assert_eq!(at(later), None);
        set_pickups(Vec::new());
    }

    /// ROM-gated (CA_ROM): the lobby's clan button changes nothing, the create button opens the room creation.
    #[test]
    fn rom_lobby_clicks_tell_dead_buttons_from_live_ones() {
        let Ok(rom) = dc_rom::resolve_rom() else {
            eprintln!("skipped: no CA_ROM");
            return;
        };
        events::open(None).unwrap();
        let mut m = Menu::new(crate::menu::MenuOptions {
            auth: "127.0.0.1:9".parse().unwrap(),
            user: "t".into(),
            link: crate::menu::link::LinkOptions::new("t"),
            rom: Some(rom),
            font: None,
            width: 1024,
            height: 768,
        });
        m.open(crate::menu::Go::Lobby);
        // every lobby bar button is live since Wave 3; a dead click is one that lands on no widget at all
        // (the corner hits the background tile, which has no command: the click changes nothing)
        let at = [1.0, 1.0];
        assert!(!click_at(&mut m, at, "lobby.background", true));
        let Resolved::Part { at, .. } = resolve(&m, "lobby.create") else {
            panic!("no create button");
        };
        assert!(click_at(&mut m, at, "lobby.create", true));
        assert_eq!(m.screen_name(), "create");
        assert_eq!(
            resolve(&m, "lobby.shop"),
            Resolved::OtherScreen("lobby".into())
        );
        assert!(matches!(
            resolve(&m, "cmd:999999"),
            Resolved::NoRect {
                command: Some(999999),
                ..
            }
        ));
    }

    #[test]
    fn a_menu_verb_waits_through_the_match_and_times_out() {
        let steps =
            parse("{\"do\":\"click\",\"widget\":\"room.ready\",\"after\":0,\"timeout\":0.01}")
                .unwrap();
        let mut r = StepRunner::new(steps, true);
        let mut view = ViewAngles::default();
        let mut out = Vec::new();
        r.poll(&mut Here::Game {
            view: &mut view,
            out: &mut out,
        });
        assert_eq!(r.failed.len(), 0);
        std::thread::sleep(Duration::from_millis(30));
        r.poll(&mut Here::Game {
            view: &mut view,
            out: &mut out,
        });
        assert_eq!(r.failed.len(), 1);
        assert!(r.failed[0].contains("timeout"), "{:?}", r.failed);
    }
}
