//! The Fire Team (mode class 5) score board (FIRETEAM_2009 §3.7).
//!
//! In class 5 the score key shows this board instead of the two-team one. It is one window: the co-op section's
//! back picture at the board window's place and size, the score picture of the HUD set at the result mark's place,
//! the operation picture (the last 0x45 caption) at the co-op operation keys, eight column labels and up to 12 rows
//! sorted by play points, kills and deaths. Each row has the place number, level icon, name, clan mark and name,
//! kills, deaths, mission, best life time, best kill and play points at the co-op section's `Player_*` points, the
//! own row under the translucent bar of the ordinary board.
//!
//! Show and hide: a press while the board is not open opens and shows it and plays the board sound; a release while
//! it is open closes it (no sound). The result message 0x46 hides it in class 5 without closing it (the key must go
//! up and down again); 0x44, 0x45 and the board's creation close it (0x48 leaves it). The forced flag of the 2009
//! board is never set (below: its one call with 1 runs only outside class 5, where the function returns at once), so
//! DeCombat has no forced state.
//!
//! No key or texture text is in this file: the keys are read from the user's `CShell.dll` by rva and accepted only
//! by length and SHA-256 prefix; the values come from the user's layout table at run time.
// EVIDENCE: cshell+0x61e40 (per frame: in class 5 the score key's state goes to cshell+0x7d530, the ordinary board
// is not called), cshell+0x7d530 (forced flag +0x10 clear: down and +0x50 clear -> +0x50 := 1, container shown, caption
// refreshed, the board sound; up and +0x50 set -> hidden, +0x50 := 0), cshell+0x7cac0 (container shown flag)
// EVIDENCE: cshell+0x7caf0 (the forced flag: returns at once outside class 5; with 0: +0x50 := 0, hidden, +0x10 := 0;
// with 1: +0x10 := 1), cshell+0x49a40 (the message dispatcher; its callers of cshell+0x7caf0 are its 0x44, 0x45
// and 0x46 cases, and the board's creation cshell+0x7d0d0 is the fourth)
// DISASM: cshell+0x49d5c..0x49d60 (0x44: push 0, push 0, call cshell+0x7caf0), cshell+0x4a59a..0x4a59e (0x45: the
// same), cshell+0x4a98c..0x4a9da (0x46: `cmp edi, 5`; class 5: cshell+0x7cac0 with 0; other classes: push the
// winner byte, push 1, call cshell+0x7caf0), cshell+0x4ab30..0x4ab38 (0x48 calls cshell+0x76db0, not
// cshell+0x7caf0), cshell+0x7d4e0..0x7d4e4 (the creation ends with cshell+0x7caf0(0, 0))
// EVIDENCE: cshell+0x7d0d0 (window: back picture at the board window keys cshell+0x51f60 / 0x51fd0; the HUD set's
// score picture cshell+0x521f0 at cshell+0x52180 with cshell+0x52110; the own bar; the row origin cshell+0x53100 and
// step cshell+0x53170), cshell+0x7ae70 (eight labels: string id and point per column), cshell+0x7b370 (the operation
// picture), cshell+0x7b910 (the row's controls), cshell+0x7d980 (rows placed: x = origin x, y = origin y + step x
// index, at most 12; the own row's bar at (x - 2, y + 1), 286 x 28, 0x4cffffff; DISASM cshell+0x7da1c..0x7da31: x
// from +0x28, y from +0x2c plus the step times the index; cshell+0x7dbfc..0x7dc47: the bar at x - 2, y + 1, width the
// word +0x9c, height 28.0), cshell+0x7e5d0 (the sort: +0x808
// greater, then +0x7f0 greater, then +0x7f4 smaller), cshell+0x7ea90 (+0x7f0 kills, +0x7f4 deaths, +0x808 play points)

use super::board::{BoardColumns, OWN_BAR_COLOUR, OWN_BAR_INSET, OWN_BAR_SIZE};
use super::items::DrawItem;
use super::layout::{HudLayout, TextStyle};
use super::state::HudState;
use dc_ui_data::layout::parse_value;
use dc_ui_data::names::{read_pinned, Pin, CSHELL_REL_PATH};
use dc_ui_data::{HudSection, LayoutTable, UiStrings, Value};
use std::path::Path;

/// Rows of the board.
// DISASM: cshell+0x7da06 (`cmp eax, 0xc`)
pub const MAX_ROWS: usize = 12;

/// One pinned key of the co-op section the board reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoopBoardKey {
    BackTex,
    OperationPos,
    OperationRect,
    NameLabel,
    ClanLabel,
    KillLabel,
    DeathLabel,
    MissionLabel,
    LifeLabel,
    BestKillLabel,
    PointsLabel,
    NameLabelPos,
    ClanLabelPos,
    KillLabelPos,
    DeathLabelPos,
    MissionLabelPos,
    LifeLabelPos,
    BestKillLabelPos,
    PointsLabelPos,
    RankAt,
    LevelAt,
    NameAt,
    ClanMarkAt,
    ClanNameAt,
    KillAt,
    DeathAt,
    MissionAt,
    LifeAt,
    BestKillAt,
    PointsAt,
}

/// `(key, literal rva, sha16, length, rva of the code that reads it)`.
// DISASM: cshell+0x7d176 (back picture), cshell+0x7b3b3 / 0x7b3c7 (operation), cshell+0x7aeeb..0x7af63 (the label
// ids and points pushed into the column array), cshell+0x7b9af..0x7c74c (the row keys pushed with the section)
const COOP_BOARD_PINS: [(CoopBoardKey, u32, &str, usize, u32); 30] = [
    (
        CoopBoardKey::BackTex,
        0x3d5c94,
        "1dcc15b8e98f3ebe",
        17,
        0x7d0d0,
    ),
    (
        CoopBoardKey::OperationPos,
        0x3d5b2c,
        "1b2ece5cbe658cfa",
        16,
        0x7b370,
    ),
    (
        CoopBoardKey::OperationRect,
        0x3d5b18,
        "4138eb01bba7a806",
        17,
        0x7b370,
    ),
    (
        CoopBoardKey::NameLabel,
        0x3d5a9c,
        "b032983738be117f",
        13,
        0x7ae70,
    ),
    (
        CoopBoardKey::ClanLabel,
        0x3d5a8c,
        "6ecbe614a3b2c5be",
        13,
        0x7ae70,
    ),
    (
        CoopBoardKey::KillLabel,
        0x3d5a7c,
        "962095349b293c7a",
        13,
        0x7ae70,
    ),
    (
        CoopBoardKey::DeathLabel,
        0x3d5a6c,
        "f1b20ca034b3e54e",
        14,
        0x7ae70,
    ),
    (
        CoopBoardKey::MissionLabel,
        0x3d5a58,
        "1fe34b57a7646f1f",
        16,
        0x7ae70,
    ),
    (
        CoopBoardKey::LifeLabel,
        0x3d5a40,
        "77e1e84cfc37c7a0",
        21,
        0x7ae70,
    ),
    (
        CoopBoardKey::BestKillLabel,
        0x3d5a2c,
        "2248bf1143c24a5a",
        17,
        0x7ae70,
    ),
    (
        CoopBoardKey::PointsLabel,
        0x3d5a18,
        "dc1eb8a13d04c338",
        18,
        0x7ae70,
    ),
    (
        CoopBoardKey::NameLabelPos,
        0x3d5a0c,
        "fc250fc497d9b9b7",
        8,
        0x7ae70,
    ),
    (
        CoopBoardKey::ClanLabelPos,
        0x3d5a00,
        "19f6374c99343f52",
        8,
        0x7ae70,
    ),
    (
        CoopBoardKey::KillLabelPos,
        0x3d59f4,
        "8770c794f58a35ec",
        8,
        0x7ae70,
    ),
    (
        CoopBoardKey::DeathLabelPos,
        0x3d59e8,
        "1e336882e39d2691",
        9,
        0x7ae70,
    ),
    (
        CoopBoardKey::MissionLabelPos,
        0x3d59dc,
        "500b7b1b2aa8efc0",
        11,
        0x7ae70,
    ),
    (
        CoopBoardKey::LifeLabelPos,
        0x3d59c8,
        "86adef75acff43a8",
        16,
        0x7ae70,
    ),
    (
        CoopBoardKey::BestKillLabelPos,
        0x3d59b8,
        "8e0f10f4c4e99641",
        12,
        0x7ae70,
    ),
    (
        CoopBoardKey::PointsLabelPos,
        0x3d59a8,
        "11369e986fc03aac",
        13,
        0x7ae70,
    ),
    (
        CoopBoardKey::RankAt,
        0x3d1fa8,
        "20b1cc5ef110add2",
        14,
        0x7b910,
    ),
    (
        CoopBoardKey::LevelAt,
        0x3d1fb8,
        "af996a88dc3fd6ca",
        15,
        0x7b910,
    ),
    (
        CoopBoardKey::NameAt,
        0x3d2008,
        "d98caf011ca88dd1",
        14,
        0x7b910,
    ),
    (
        CoopBoardKey::ClanMarkAt,
        0x3d202c,
        "e17647073fabf828",
        18,
        0x7b910,
    ),
    (
        CoopBoardKey::ClanNameAt,
        0x3d2018,
        "4f9e9836ceb76638",
        18,
        0x7b910,
    ),
    (
        CoopBoardKey::KillAt,
        0x3d2054,
        "dc5eadf0fdf8a300",
        14,
        0x7b910,
    ),
    (
        CoopBoardKey::DeathAt,
        0x3d2064,
        "a4860c1269682462",
        15,
        0x7b910,
    ),
    (
        CoopBoardKey::MissionAt,
        0x3d2074,
        "802af19fe8dcbd15",
        17,
        0x7b910,
    ),
    (
        CoopBoardKey::LifeAt,
        0x3d5b68,
        "57601af4f369f833",
        22,
        0x7b910,
    ),
    (
        CoopBoardKey::BestKillAt,
        0x3d5b54,
        "25c5ec50ee00dad2",
        18,
        0x7b910,
    ),
    (
        CoopBoardKey::PointsAt,
        0x3d5b40,
        "01c44ccc39684964",
        19,
        0x7b910,
    ),
];

impl CoopBoardKey {
    pub const ALL: [CoopBoardKey; 30] = {
        let mut a = [CoopBoardKey::BackTex; 30];
        let mut i = 0;
        while i < 30 {
            a[i] = COOP_BOARD_PINS[i].0;
            i += 1;
        }
        a
    };

    pub fn pin(self) -> Pin {
        let r = COOP_BOARD_PINS[self as usize];
        Pin {
            what: "co-op board layout key",
            rva: r.1,
            sha16: r.2,
            len: r.3,
        }
    }

    /// Rva of the function that reads the key.
    pub fn evidence(self) -> u32 {
        COOP_BOARD_PINS[self as usize].4
    }
}

/// The board's own keys (the co-op section); the window, score picture, row origin and step, fonts, colours, level
/// icon size and header font come from the ordinary board's HUD set keys ([`super::layout::BoardLayout`],
/// [`BoardColumns`], [`super::layout::ResultMarkLayout`]), which the 2009 board reads too.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CoopBoardLayout {
    /// The back picture (drawn at the board window's place and size).
    pub back: Option<String>,
    /// The operation picture's point (relative to the window) and size.
    pub operation: Option<([i32; 2], [i32; 2])>,
    /// The column labels in the 2009 column order (text, point relative to the window).
    pub labels: Vec<(String, [i32; 2])>,
    /// The row's place number, level icon, clan name, clan mark and mission points (the ordinary board's helpers
    /// read them from here); level size, clan colour and header font are the HUD set's.
    pub cols: BoardColumns,
    pub name: Option<[i32; 2]>,
    pub kills: Option<[i32; 2]>,
    pub deaths: Option<[i32; 2]>,
    pub life: Option<[i32; 2]>,
    pub best_kill: Option<[i32; 2]>,
    pub points: Option<[i32; 2]>,
}

impl CoopBoardLayout {
    /// The layout from the user's CShell key texts and the loaded layout table; `base` is the ordinary board's columns
    /// (level icon size, clan colour, header font).
    pub fn from_rom(
        rom: &Path,
        table: &LayoutTable,
        strings: Option<&UiStrings>,
        base: &BoardColumns,
    ) -> Option<CoopBoardLayout> {
        let pe = dc_rom::PeFile::from_file(&rom.join(CSHELL_REL_PATH[0]).join(CSHELL_REL_PATH[1]))
            .ok()?;
        let section = read_pinned(&pe, &HudSection::Coop.pin()?).ok()?;
        let keys: Vec<String> = CoopBoardKey::ALL
            .iter()
            .map(|k| read_pinned(&pe, &k.pin()))
            .collect::<Result<_, _>>()
            .ok()?;
        let sec = table.section(&section)?;
        Some(Self::from_table(
            |k| sec.raw(&keys[k as usize]).map(str::to_string),
            strings,
            base,
        ))
    }

    /// The layout from a key lookup (`raw(key)` = the key's value text in the co-op section).
    pub fn from_table(
        raw: impl Fn(CoopBoardKey) -> Option<String>,
        strings: Option<&UiStrings>,
        base: &BoardColumns,
    ) -> CoopBoardLayout {
        use CoopBoardKey as K;
        let value = |k: K| raw(k).map(|s| parse_value(&s));
        let pair = |k: K| match value(k)? {
            Value::Pair(p) => Some(p),
            Value::Rect(r) => Some([r[0], r[1]]),
            _ => None,
        };
        let int = |k: K| match value(k)? {
            Value::Int(i) => Some(i),
            _ => None,
        };
        // a size key may be a pair or a rectangle (its last two values)
        let size = |k: K| match value(k)? {
            Value::Pair(p) => Some(p),
            Value::Rect(r) => Some([r[2] - r[0], r[3] - r[1]]),
            _ => None,
        };
        let label = |id: K, pos: K| -> Option<(String, [i32; 2])> {
            let s = strings?.get(u32::try_from(int(id)?).ok()?)?;
            Some((s.to_string(), pair(pos)?))
        };
        // EVIDENCE: cshell+0x7ae70 (columns name, clan, kill, death, mission, best life time, best kill, play points)
        let labels = [
            (K::NameLabel, K::NameLabelPos),
            (K::ClanLabel, K::ClanLabelPos),
            (K::KillLabel, K::KillLabelPos),
            (K::DeathLabel, K::DeathLabelPos),
            (K::MissionLabel, K::MissionLabelPos),
            (K::LifeLabel, K::LifeLabelPos),
            (K::BestKillLabel, K::BestKillLabelPos),
            (K::PointsLabel, K::PointsLabelPos),
        ]
        .into_iter()
        .filter_map(|(i, p)| label(i, p))
        .collect();
        CoopBoardLayout {
            back: raw(K::BackTex)
                .map(|s| s.trim().trim_matches('"').to_string())
                .filter(|s| !s.is_empty()),
            operation: pair(K::OperationPos).zip(size(K::OperationRect)),
            labels,
            cols: BoardColumns {
                place: pair(K::RankAt),
                // EVIDENCE: cshell+0x7b910 (the level icon at the co-op point with the HUD set's size cshell+0x53480)
                level: pair(K::LevelAt).zip(base.level.map(|l| l.1)),
                place_label: None,
                name_label: None,
                header_font: base.header_font,
                header_font_size: base.header_font_size,
                clan_label: None,
                mission_label: None,
                clan_at: pair(K::ClanNameAt),
                clan_colour: base.clan_colour,
                mission: pair(K::MissionAt),
                clan_mark_at: pair(K::ClanMarkAt),
                points_label: None,
                single_window: None,
            },
            name: pair(K::NameAt),
            kills: pair(K::KillAt),
            deaths: pair(K::DeathAt),
            life: pair(K::LifeAt),
            best_kill: pair(K::BestKillAt),
            points: pair(K::PointsAt),
        }
    }
}

/// The board's open / shown state (2009 board +0x50 and the container's shown flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CoopBoardShow {
    pub open: bool,
    pub shown: bool,
}

impl CoopBoardShow {
    /// The frame's score key state; `true` when the board opened (its sound plays).
    pub fn key(&mut self, down: bool) -> bool {
        if down && !self.open {
            self.open = true;
            self.shown = true;
            return true;
        }
        if !down && self.open {
            *self = CoopBoardShow::default();
        }
        false
    }

    /// 0x46 in class 5: hidden, still open.
    pub fn hide(&mut self) {
        self.shown = false;
    }

    /// 0x44, 0x45: closed.
    pub fn close(&mut self) {
        *self = CoopBoardShow::default();
    }
}

/// A play point count with a comma every three digits.
// EVIDENCE: cshell+0x7b910 (the play point text: "0" for 0, else groups of three digits, each group above the lowest
// joined by a comma: the function writes the comma itself) (CLI-1978)
pub fn points_text(n: u32) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// One row's values.
#[derive(Debug, Clone, PartialEq)]
pub struct CoopBoardRow<'a> {
    pub row: &'a super::state::BoardRow,
    pub values: super::coopresult::CoopRowValues,
}

/// The rows in board order: play points greater, kills greater, deaths smaller (then the player id), at most
/// [`MAX_ROWS`].
///
/// 2009 places only the rows whose state byte (+0x7dc) is 1 in this list (with a place number); rows with 3 go to a
/// second list at another origin (x +0x40, y +0x44) with most of their texts hidden, any other value hides the row
/// (cshell+0x7d980, cshell+0x7a280). What the state values stand for was not traced (cshell+0x2c430 passes it).
// DC-DEFAULT: CLI-1977 (proposed) every roster row counts as state 1: DeCombat's co-op roster holds only the players of
// the match, and no server value is mapped to the state byte
// DC-DEFAULT: CLI-1977 (proposed) the row values: kills and deaths of the roster; mission the 0x6b `v64`; play
// points, best kill and best life time the record's total score (+0x1f4), kill score (+0x200) and longest lifetime
// (+0x1fc) that the result screen shows (the 0x6b handler's arguments to the board, cshell+0x2c430, are not mapped
// one by one; the best kill argument is a 16-bit value like the kill score)
pub fn rows(s: &HudState) -> Vec<CoopBoardRow<'_>> {
    let mut rows: Vec<CoopBoardRow<'_>> = s
        .roster
        .values()
        .map(|r| CoopBoardRow {
            row: r,
            values: s.coop_rows.get(&r.pid).copied().unwrap_or_default(),
        })
        .collect();
    rows.sort_by(|a, b| {
        b.values
            .play_points
            .cmp(&a.values.play_points)
            .then(b.row.kills.cmp(&a.row.kills))
            .then(a.row.deaths.cmp(&b.row.deaths))
            .then(a.row.pid.cmp(&b.row.pid))
    });
    rows.truncate(MAX_ROWS);
    rows
}

fn img(tex: &str, pos: [i32; 2], size: [i32; 2]) -> DrawItem {
    DrawItem::Image {
        tex: tex.to_string(),
        src: [size[0] as f32, size[1] as f32],
        dst: [pos[0] as f32, pos[1] as f32, size[0] as f32, size[1] as f32],
        tint: [255; 4],
        turn: None,
    }
}

fn left(style: TextStyle, pos: [i32; 2], s: String) -> DrawItem {
    DrawItem::Text {
        style,
        pos: [pos[0] as f32, pos[1] as f32],
        text: s,
        right: false,
    }
}

fn centred(style: TextStyle, pos: [i32; 2], s: String) -> DrawItem {
    DrawItem::Label {
        style,
        pos: [pos[0] as f32, pos[1] as f32],
        text: s,
        anchor: [0.5, 0.0],
    }
}

/// Draws the board.
pub fn draw(out: &mut Vec<DrawItem>, layout: &HudLayout, s: &HudState) {
    let b = &layout.board;
    let l = &layout.coop_board;
    let (origin, size) = match &b.window {
        Some(w) => (w.pos, w.size),
        None => match b.panel {
            Some((r, _)) => ([r[0], r[1]], [r[2], r[3]]),
            None => ([0, 0], [0, 0]),
        },
    };
    match (&l.back, b.panel) {
        (Some(t), _) => out.push(img(t, origin, size)),
        (None, Some((r, c))) => out.push(DrawItem::Fill {
            rect: [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32],
            colour: c,
        }),
        _ => {}
    }
    // the HUD set's score picture at the result mark's point (cshell+0x7d0d0)
    let rm = &layout.result_mark;
    if let Some(t) = &rm.score {
        out.push(img(
            t,
            [origin[0] + rm.pos[0], origin[1] + rm.pos[1]],
            rm.size,
        ));
    }
    // the operation picture: the last 0x45 caption (FIRETEAM_2009 §2.6.1)
    if let (Some((at, sz)), Some(t)) = (
        l.operation,
        s.intro_block
            .as_ref()
            .and_then(|i| i.caption.as_deref())
            .filter(|c| !c.is_empty()),
    ) {
        out.push(img(t, [origin[0] + at[0], origin[1] + at[1]], sz));
    }
    let style = |colour: [u8; 4]| TextStyle {
        font: b.font,
        colour,
        size: b.font_size,
    };
    let header = TextStyle {
        font: l.cols.header_font.unwrap_or(b.font),
        colour: [255; 4],
        size: l.cols.header_font_size.or(b.font_size),
    };
    // EVIDENCE: cshell+0x7ae70 (each column's header text control is made with flags 0x14: centred on its `Pos_*`
    // point, top); cshell+0x2ee7c0 (drawn x = x - width / 2 with flag 0x04, x - width with 0x02), cshell+0x2ee810
    // (drawn y = y - height / 2 with 0x40, y - height with 0x20): 0x14 holds 0x04 and no vertical bit
    for (t, p) in &l.labels {
        out.push(centred(
            header,
            [origin[0] + p[0], origin[1] + p[1]],
            t.clone(),
        ));
    }
    let small: &[String] = layout
        .rank_icons
        .as_ref()
        .map_or(&[], |r| r.small.as_slice());
    for (i, cr) in rows(s).into_iter().enumerate() {
        let r = cr.row;
        let x = origin[0] + b.rows[0];
        let y = origin[1] + b.rows[1] + b.row_step * i as i32;
        let own = Some(r.pid) == s.own_pid;
        let colour = if own { b.own } else { b.alive };
        if own {
            let [ix, iy] = OWN_BAR_INSET;
            let [w, h] = OWN_BAR_SIZE;
            out.push(DrawItem::Fill {
                rect: [(x + ix) as f32, (y + iy) as f32, w as f32, h as f32],
                colour: OWN_BAR_COLOUR,
            });
        }
        // EVIDENCE: cshell+0x7b910 (the place control at `Player_RankPos` is made with flags 1: left-aligned on its
        // point, like the name and the clan name; the numbers take 4, centred); cshell+0x2ee7c0 (flag 0x04 moves x
        // by half the width, 0x02 by the whole; 1 holds neither: the text starts at x)
        if let Some(p) = l.cols.place {
            out.push(left(
                style(b.alive),
                [x + p[0], y + p[1]],
                (i + 1).to_string(),
            ));
        }
        let mark = s.row_marks.get(&r.pid);
        let rank = s.ranks.get(&r.pid).copied().unwrap_or(0);
        let level = super::board::level_index(mark, rank);
        if let Some(icon) = super::board::row_icon(&l.cols, small, level, &r.name, [x, y]) {
            out.push(img(&icon.tex, icon.pos, icon.size));
        }
        // a dead row: every text in the dead colour (cshell+0x7aa50)
        let dead = (!own && r.dead).then_some(b.dead);
        let st = style(dead.unwrap_or(colour));
        if let Some(p) = l.name {
            let c = super::board::name_colour(mark, colour, dead, s.mode_class);
            out.push(left(style(c), [x + p[0], y + p[1]], r.name.clone()));
        }
        if let (Some(p), Some((clan, c))) = (
            l.cols.clan_at,
            super::board::clan_text(&l.cols, mark, dead, b.alive),
        ) {
            out.push(left(style(c), [x + p[0], y + p[1]], clan));
        }
        if let Some((bg, emblem, rr)) =
            super::board::clan_mark_layers(&l.cols, &layout.clan_marks, mark, [x, y])
        {
            crate::menu::clanpage::mark_cropped(bg, emblem, rr, out);
        }
        let v = cr.values;
        for (at, t) in [
            (l.kills, r.kills.to_string()),
            (l.deaths, r.deaths.to_string()),
            (
                l.cols.mission,
                super::board::mission_text(mark, s.mode_class),
            ),
            (l.life, v.lifetime_text()),
            (l.best_kill, v.kill_score.to_string()),
            (l.points, points_text(v.play_points)),
        ] {
            if let Some(p) = at {
                out.push(centred(st, [x + p[0], y + p[1]], t));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::state::BoardRow;

    fn row(pid: u8, kills: i32, deaths: i32) -> BoardRow {
        BoardRow {
            pid,
            name: format!("p{pid}"),
            team: 1,
            kills,
            deaths,
            dead: false,
            ping: None,
        }
    }

    #[test]
    fn the_key_opens_the_release_closes_and_the_result_only_hides() {
        let mut b = CoopBoardShow::default();
        assert!(b.key(true), "the press opens and plays the sound");
        assert!(b.shown);
        assert!(!b.key(true), "held: nothing more");
        b.hide();
        assert!(!b.shown && b.open, "0x46 hides it, still open");
        assert!(!b.key(true), "held after 0x46: stays hidden");
        assert!(!b.shown);
        assert!(!b.key(false));
        assert_eq!(b, CoopBoardShow::default(), "the release closes it");
        assert!(b.key(true), "a new press opens it again");
        b.close();
        assert_eq!(b, CoopBoardShow::default());
    }

    #[test]
    fn rows_sort_by_points_then_kills_then_fewer_deaths() {
        let mut s = HudState::default();
        for r in [row(1, 5, 1), row(2, 9, 0), row(3, 5, 0), row(4, 1, 9)] {
            s.roster.insert(r.pid, r);
        }
        s.coop_rows.entry(4).or_default().play_points = 500;
        let order: Vec<u8> = rows(&s).iter().map(|r| r.row.pid).collect();
        assert_eq!(order, [4, 2, 3, 1]);
        for p in 10..30 {
            s.roster.insert(p, row(p, 0, 0));
        }
        assert_eq!(rows(&s).len(), MAX_ROWS);
    }

    /// Class 5: the held key draws the co-op board (its back picture, the rows' play points) and not the two-team
    /// board; the result message hides it; other classes keep the ordinary board.
    #[test]
    fn class_5_draws_the_coop_board_instead_of_the_team_board() {
        use crate::hud::items::build;
        let mut l = crate::hud::layout::HudLayout::fallback();
        l.board.window = Some(crate::hud::layout::Img {
            tex: "window.dtx".into(),
            pos: [10, 20],
            size: [1000, 600],
        });
        l.board.rows = [0, 150];
        l.board.row_step = 30;
        l.coop_board.back = Some("coop_back.dtx".into());
        l.coop_board.points = Some([800, 0]);
        let mut s = HudState {
            life_state: 1,
            own_pid: Some(1),
            mode_class: Some(5),
            ..HudState::default()
        };
        s.roster.insert(1, row(1, 3, 0));
        s.coop_rows.entry(1).or_default().play_points = 12345;
        let texs = |s: &HudState| -> Vec<String> {
            build(&l, s, &|_, _| 0.0, &|_| None)
                .into_iter()
                .filter_map(|i| match i {
                    DrawItem::Image { tex, .. } => Some(tex),
                    DrawItem::Label { text, .. } => Some(text),
                    _ => None,
                })
                .collect()
        };
        assert!(!texs(&s).contains(&"coop_back.dtx".to_string()), "closed");
        s.show_board = true;
        s.coop_board.key(true);
        let t = texs(&s);
        assert!(t.contains(&"coop_back.dtx".to_string()), "{t:?}");
        assert!(t.contains(&"12,345".to_string()), "{t:?}");
        assert!(
            !t.contains(&"window.dtx".to_string()),
            "no team board: {t:?}"
        );
        s.coop_board.hide();
        assert!(
            !texs(&s).contains(&"coop_back.dtx".to_string()),
            "0x46 hides it"
        );
        s.mode_class = Some(1);
        let t = texs(&s);
        assert!(t.contains(&"window.dtx".to_string()), "{t:?}");
        assert!(!t.contains(&"coop_back.dtx".to_string()));
    }

    /// CLI-1982: after 0x3f a class-5 room shows the co-op board (rows with play points), not the ALPHA / BRAVO team
    /// board and not its win / lose header; other classes keep the team board (CLI-80 / CLI-682).
    #[test]
    fn class_5_result_screen_draws_the_coop_board() {
        use crate::hud::items::build;
        use crate::hud::state::ResultMark;
        let mut l = crate::hud::layout::HudLayout::fallback();
        l.board.window = Some(crate::hud::layout::Img {
            tex: "window.dtx".into(),
            pos: [10, 20],
            size: [1000, 600],
        });
        l.board.rows = [0, 150];
        l.board.row_step = 30;
        l.coop_board.back = Some("coop_back.dtx".into());
        l.coop_board.points = Some([800, 0]);
        l.result_mark.win = Some("win".into());
        let mut s = HudState {
            own_pid: Some(1),
            mode_class: Some(5),
            result_mark: Some(ResultMark::Win),
            result_mark_at: Some(1000),
            now_ms: 7000,
            ..HudState::default()
        };
        s.roster.insert(1, row(1, 88, 4));
        s.coop_rows.entry(1).or_default().play_points = 14118;
        s.coop_board.hide();
        s.on_result_screen(false, 1, 7000);
        let texs = |s: &HudState| -> Vec<String> {
            build(&l, s, &|_, _| 0.0, &|_| None)
                .into_iter()
                .filter_map(|i| match i {
                    DrawItem::Image { tex, .. } => Some(tex),
                    DrawItem::Label { text, .. } => Some(text),
                    _ => None,
                })
                .collect()
        };
        let t = texs(&s);
        assert!(t.contains(&"coop_back.dtx".to_string()), "{t:?}");
        assert!(t.contains(&"14,118".to_string()), "{t:?}");
        assert!(
            !t.contains(&"window.dtx".to_string()),
            "no team board: {t:?}"
        );
        assert!(!t.contains(&"win".to_string()), "no win header: {t:?}");
        s.mode_class = Some(1);
        let t = texs(&s);
        assert!(t.contains(&"window.dtx".to_string()), "{t:?}");
        assert!(!t.contains(&"coop_back.dtx".to_string()));
    }

    /// CLI-1981: a hit's points (0xd7 sub 3) move the board's play points as a kill's (sub 1) do; the result row's
    /// total score (+0x1f4) takes sub 1 only. A Cabin Fever run showed 1,515 on the board beside a HUD score of 1566.
    #[test]
    fn hit_points_move_the_board_and_not_the_result_total() {
        let mut s = HudState {
            own_pid: Some(1),
            mode_class: Some(5),
            ..HudState::default()
        };
        s.roster.insert(1, row(1, 14, 0));
        crate::hud::npcbar::on_points(&mut s, 1, 51, 1515, true, 1_000);
        crate::hud::npcbar::on_points(&mut s, 1, 51, 1566, false, 2_000);
        let v = s.coop_rows[&1];
        assert_eq!((v.play_points, v.total), (1566, 1515));
        assert_eq!(s.coop.score, 1566, "the HUD score and the board agree");
    }

    #[test]
    fn header_labels_are_centred_and_the_place_is_left_aligned() {
        let mut l = crate::hud::layout::HudLayout::fallback();
        l.board.rows = [0, 150];
        l.coop_board.labels = vec![("Play Point".into(), [900, 133])];
        l.coop_board.cols.place = Some([14, 9]);
        let mut s = HudState {
            own_pid: Some(1),
            mode_class: Some(5),
            ..HudState::default()
        };
        s.roster.insert(1, row(1, 3, 0));
        let mut out = Vec::new();
        draw(&mut out, &l, &s);
        let label = out.iter().find_map(|i| match i {
            DrawItem::Label { text, anchor, .. } if text == "Play Point" => Some(*anchor),
            _ => None,
        });
        assert_eq!(label, Some([0.5, 0.0]), "cshell+0x7ae70 flags 0x14");
        let place = out.iter().find_map(|i| match i {
            DrawItem::Text { text, right, .. } if text == "1" => Some(*right),
            _ => None,
        });
        assert_eq!(place, Some(false), "cshell+0x7b910 flags 1");
    }

    #[test]
    fn play_points_take_thousands_commas() {
        assert_eq!(points_text(0), "0");
        assert_eq!(points_text(999), "999");
        assert_eq!(points_text(1000), "1,000");
        assert_eq!(points_text(1234567), "1,234,567");
    }

    #[test]
    fn the_layout_reads_pairs_rects_and_label_ids() {
        let raw = |k: CoopBoardKey| -> Option<String> {
            Some(
                match k {
                    CoopBoardKey::BackTex => "\"back.dtx\"",
                    CoopBoardKey::OperationPos => "(10, 20)",
                    CoopBoardKey::OperationRect => "(0, 0, 200, 40)",
                    CoopBoardKey::KillAt => "(300, 2)",
                    _ => return None,
                }
                .to_string(),
            )
        };
        let l = CoopBoardLayout::from_table(raw, None, &BoardColumns::default());
        assert_eq!(l.back.as_deref(), Some("back.dtx"));
        assert_eq!(l.operation, Some(([10, 20], [200, 40])));
        assert_eq!(l.kills, Some([300, 2]));
        assert!(l.labels.is_empty(), "no string table: no labels");
    }

    #[test]
    fn pins_are_in_key_order() {
        for (i, k) in CoopBoardKey::ALL.iter().enumerate() {
            assert_eq!(*k as usize, i);
        }
    }

    /// The pinned keys resolve in the user's ROM and the board draws its parts.
    #[test]
    fn rom_coop_board_keys_resolve() {
        let Ok(rom) = std::env::var("CA_ROM") else {
            println!("skipped: CA_ROM unset");
            return;
        };
        let rom = std::path::Path::new(&rom);
        let pe = dc_rom::PeFile::from_file(&rom.join(CSHELL_REL_PATH[0]).join(CSHELL_REL_PATH[1]))
            .expect("cshell");
        for k in CoopBoardKey::ALL {
            read_pinned(&pe, &k.pin()).unwrap_or_else(|e| panic!("{k:?}: {e:?}"));
        }
        let hud = crate::hud::Hud::from_rom(rom, 1024, 768, None).expect("ROM HUD");
        let l = hud.layout.coop_board.clone();
        println!("{l:?}");
        assert!(l.back.is_some(), "the back picture");
        assert!(l.operation.is_some(), "the operation picture");
        assert!(l.name.is_some() && l.kills.is_some() && l.points.is_some());
    }
}
