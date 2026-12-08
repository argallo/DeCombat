//! Shared by the ROM statement tests (`coop_statements_rom.rs`, `coop_mission_rom.rs`): the kind of a statement's
//! target, found among the world's objects by name, and the grade of the statement (DSV-680). Object kinds are named by
//! their role; classes the server does not read are matched by `sha256[:16]` hex of the class name and its length.
#![allow(dead_code)]

use std::collections::BTreeMap;

use dc_dserver::script::{MsgTrace, Taken};
use dc_dserver::world::WorldInfo;

/// Role names of the object classes the statements address beside the ones the server reads (class key:
/// `sha256[:16]` hex of the class name and its length; FIRETEAM_2009 §3.4 for the first ones).
// SPEC: FIRETEAM_2009.md §3.4 (class table)
// OBSERVED: ROM CabinFever and SANDHOG_CP1 (the classes of the objects their statements name, 2026-12-07 evidence
// runs; hashes only)
pub const CLASS_ROLES: &[(&str, usize, &str)] = &[
    ("da1d7de44f7660e9", 8, "AI volume"),
    ("0878a7b251301f5d", 14, "game control"),
    ("6d267057c5c0d640", 13, "target trigger"),
    ("87b681a48dde3f52", 10, "light group"),
    ("80e9f4c6b49e600c", 7, "sound object"),
    ("dc800a8131725ee2", 9, "effect object"),
    ("a6c4f47d4fded3e2", 9, "key framer"),
    ("86ea234676d3a48e", 15, "activation box"),
    ("6fe7e0eb8921d10c", 14, "player start point"),
    ("9819e9e19f000398", 15, "world properties"),
    ("ebbd45154c24defa", 9, "breakable"),
    ("ca6482a42babcb32", 9, "explosion"),
    ("33b5bf07771368ec", 10, "model"),
    ("89d1766daf24c936", 18, "rotating model"),
    ("a58c4bb4deed79bb", 8, "placed AI"),
    ("9062c0280952f80f", 14, "mission trigger"),
    ("45c6a1b82cfa6603", 14, "message trigger"),
    ("6d0d76d5a79188c0", 14, "caption trigger"),
    ("bbf4a295c774c313", 8, "prop"),
];

/// What a statement's target is, by the world's objects of that name (the first kind that has it). `classes` maps
/// every named object (lower case) to its class key.
pub fn target_kind(
    w: &WorldInfo,
    classes: &BTreeMap<Vec<u8>, (String, usize)>,
    name: &[u8],
) -> String {
    let is = |n: &[u8]| n.eq_ignore_ascii_case(name);
    if let Some(t) = w.turns.iter().find(|t| is(&t.name)) {
        return match t.kind {
            dc_dserver::doors::TurnKind::Door => "rotating door".into(),
            dc_dserver::doors::TurnKind::Switch => "switch".into(),
        };
    }
    if w.doors.iter().any(|d| is(&d.name)) {
        return "door".into();
    }
    if w.triggers.iter().any(|t| is(&t.name)) {
        return "trigger".into();
    }
    if w.mission.counters.iter().any(|c| is(&c.name)) {
        return "counter".into();
    }
    if w.mission.timers.iter().any(|c| is(&c.name)) {
        return "timer".into();
    }
    if w.kill_shapes.iter().any(|k| is(&k.name)) {
        return "kill volume".into();
    }
    if w.hazards.iter().any(|h| is(&h.shape.name)) {
        return "hazard volume".into();
    }
    if w.scripts.cameras.cameras.iter().any(|c| is(&c.name)) {
        return "camera".into();
    }
    if w.coop.music.iter().any(|m| is(&m.name)) {
        return "music".into();
    }
    if w.coop.texts.iter().any(|t| is(&t.name)) {
        return "text trigger".into();
    }
    if w.coop.spawners.iter().any(|s| is(&s.name)) {
        return "spawner".into();
    }
    if w.brushes.iter().any(|b| is(&b.name)) {
        return "model".into();
    }
    if w.destructibles.breakables.iter().any(|b| is(&b.name)) {
        return "breakable".into();
    }
    match classes.get(&name.to_ascii_lowercase()) {
        Some((h, l)) => CLASS_ROLES
            .iter()
            .find(|c| c.0 == h && c.1 == *l)
            .map_or_else(|| format!("class {h}/{l}"), |c| c.2.to_string()),
        None => "no object".into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grade {
    Handled,
    Partly,
    Skipped,
    ClientOnly,
}

/// The grade of one statement and its kind (`word > target kind`).
// DC-DEFAULT: DSV-680 (proposed) the grades of the statement kinds today
pub fn grade(t: &MsgTrace, kind: &str) -> (Grade, String) {
    let word = String::from_utf8_lossy(&t.word).into_owned();
    let label = format!("{word} > {kind}");
    let g = match t.taken {
        Taken::Spawn if kind == "spawner" => Grade::Handled,
        Taken::Count(true) | Taken::Timer | Taken::Goal => Grade::Handled,
        Taken::Lives | Taken::Complete | Taken::Freeze | Taken::HealInPart => Grade::Handled,
        Taken::MissionTimer => Grade::Handled,
        Taken::Cue => match word.as_str() {
            "play" if kind == "text trigger" => Grade::Handled,
            "moveto" | "fov" if kind == "camera" => Grade::Handled,
            // DSV-584: the cut scenes' hide is logged and counted, nothing is sent
            "hidecharacter" => Grade::Partly,
            _ => Grade::Skipped,
        },
        // DSV-682: a disabled AI volume keeps the AI out
        Taken::AiVolume if kind == "AI volume" => Grade::Handled,
        Taken::Pause => Grade::ClientOnly,
        // DSV-683: the light group's state is kept; no 2009 message is known that switches one on the clients
        Taken::Light => Grade::Partly,
        Taken::ModelOff if kind == "model" || kind == "breakable" => Grade::Handled,
        // DSV-693: a placed effect the statements switched on is taken away
        Taken::ModelOff if kind == "effect object" => Grade::Handled,
        // DSV-690: a removed trigger never fires again
        Taken::Removed if kind == "trigger" => Grade::Handled,
        Taken::Object => match (word.as_str(), kind) {
            ("on" | "off" | "lock" | "unlock", "rotating door" | "switch" | "door") => {
                Grade::Handled
            }
            ("trigger" | "lock" | "unlock", "trigger") => Grade::Handled,
            ("on" | "off", "camera" | "music") => Grade::Handled,
            // the clients get the flags; DSV-681: a solid model a statement switches is a wall of the AI navigation
            ("visible" | "solid", "model") => Grade::Handled,
            // the players' kill test and (DSV-681) the AI navigation follow them
            ("on" | "off", "kill volume") => Grade::Handled,
            ("on" | "off", "hazard volume") => Grade::Partly,
            // DSV-569: the spawn points' locks
            ("lock" | "unlock", "player start point") => Grade::Handled,
            // DSV-573: the activation boxes' locks
            ("lock" | "unlock", "activation box") => Grade::Handled,
            // DSV-693: placed effects created (and taken away), explosions set off
            ("on" | "off", "effect object") | ("on", "explosion") => Grade::Handled,
            ("visible", "effect object") if t.arg.as_deref() == Some(b"0") => Grade::Handled,
            _ => Grade::Skipped,
        },
        _ => Grade::Skipped,
    };
    (g, label)
}

/// The class key of every named object of the world bytes (names compare without case).
pub fn object_classes(bytes: &[u8]) -> BTreeMap<Vec<u8>, (String, usize)> {
    let parsed = dc_world::World::parse(bytes).expect("the world parses");
    let mut classes: BTreeMap<Vec<u8>, (String, usize)> = BTreeMap::new();
    for o in &parsed.objects {
        if let Some(n) = o.name() {
            classes
                .entry(n.to_ascii_lowercase())
                .or_insert((dc_world::hash16_hex(o.class_name), o.class_name.len()));
        }
    }
    classes
}
