//! The Fire Team result panel (mode class 5): after the round result 0x46 the mission banner (complete / failed /
//! timed out) and, one step after another, the kills and mission score, the lives multiplier and survival score,
//! the mission time and time score, the total, and for a completed mission the players' names.
// SPEC: GAME_MESSAGES_2009_S2C.md §2.1.2 (the class-5 block of 0x46); FIRETEAM_2009.md §2.6
// EVIDENCE: cshell+0x77400 (layout)
// DISASM: cshell+0x791e0 (update: the step times), cshell+0x79060 (draw)

use super::coopscore::picture;
use super::items::DrawItem;
use super::layout::{Img, TextStyle};
use super::state::HudState;
use dc_ui_data::{HudKey as K, HudView};

/// The co-op class.
const COOP_CLASS: u8 = 5;

/// The width the banners are centred in.
// DISASM: cshell+0x775c4..0x775e0 (x = (1024 - width) / 2 for each banner)
const SCREEN_W: i32 = 1024;

/// The panel time when the message carries none (stages other than 2).
// DISASM: cshell+0x4a7ff (0x3e8 kept unless stage 2 reads it)
pub const DEFAULT_PANEL_MS: u32 = 1000;

/// A count-up ends this many ms before its step does.
// DISASM: cshell+0x79350..0x796a3 (the counted value is `value * u / (step - 50)` while `u < step - 50`)
const COUNT_END_MS: u32 = 50;

/// The class-5 block of 0x46: the banner stage, six values, and for stage 2 the names, title, text and panel time.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CoopResultMsg {
    pub stage: u8,
    /// `c1` total, `c2` kills, `c3` lives multiplier, `c4` time score, `c5` survival score, `c6` mission time (ms).
    // DISASM: cshell+0x4a734..0x4a8f6 (c1 -> +0xf8, c2 -> +0xe0, c3 -> +0xe8, c4 -> +0xf4, c5 -> +0xec, c6 -> +0xf0,
    // c1 - c5 - c4 -> +0xe4); the digit rows each field fills: cshell+0x791e0 (+0xe0 kills row, +0xe4 mission row,
    // +0xe8 multiplier, +0xec survival row, +0xf0 / 1000 minutes and seconds, +0xf4 time row, +0xf8 total row)
    pub values: [u32; 6],
    pub names: Vec<String>,
    pub title: String,
    pub text: String,
    pub panel_ms: u32,
}

impl CoopResultMsg {
    /// The mission score: total less the survival and time scores.
    pub fn mission(&self) -> u32 {
        let v = self.values;
        v[0].wrapping_sub(v[4]).wrapping_sub(v[3])
    }
}

/// The banner a stage selects: 2 complete, 3 / 4 failed, 5 timed out, any other none (the previous one stays).
// EVIDENCE: cshell+0x76ee0
pub fn banner_of(stage: u8) -> Option<usize> {
    match stage {
        2 => Some(0),
        3 | 4 => Some(1),
        5 => Some(2),
        _ => None,
    }
}

/// A player's co-op values of the result screen's row: the record fields the 2009 client keeps (each written by the
/// last message that carries it).
// SPEC: GAME_MESSAGES_2009_S2C.md §3.2.1 row 21 (0x6b `m2`, `m3`, `m4` -> +0x1f4, +0x1fc, +0x200), §3.4 row 0x65
// (class 5: `c1` -> +0x208, `c3` -> +0x1f4, `c4` -> +0x1fc), §3.5 row 0xd7 (sub 1 `points` -> +0x1f4)
// EVIDENCE: cshell+0x137720 (the row copies +0x208, +0x200, +0x1fc, +0x1f4), cshell+0x130220 (the four texts: `%d`
// of +0x208 and +0x200, hours : minutes : seconds of the +0x1fc milliseconds, `%d` of +0x1f4)
// DISASM: cshell+0x1315c0 (their controls placed at the co-op row offsets: total combo, kill score, longest
// lifetime, total score)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CoopRowValues {
    /// +0x1f4: the total score column (and the result lists' sort key before the kills).
    pub total: u32,
    /// +0x1fc: the longest lifetime column, milliseconds.
    pub lifetime_ms: u32,
    /// +0x200: the kill score column (the 0x6b record's 16-bit `m4`).
    pub kill_score: u32,
    /// +0x208: the total combo column.
    pub combo: u32,
    /// The co-op board row's play points (+0x808 of the board row, not the result record): written by the full 0x6b
    /// record and by 0xd7 sub 1 and sub 3, so a hit's points (sub 3) move the board as they move the HUD score.
    // EVIDENCE: cshell+0x2c430 (its 0xd7 case calls cshell+0x7ef20 in sub 1 and in sub 3), cshell+0x7ef20 (writes the
    // board row's +0x808 and sorts the rows)
    // DC-DEFAULT: CLI-1981 (proposed) the call's values are the message's player id and total, as the sub 1 record write
    pub play_points: u32,
}

impl CoopRowValues {
    /// The lifetime text: hours, minutes and seconds of the milliseconds as two digits each, or dashes below 1 ms.
    // EVIDENCE: cshell+0x130220 (a value below 1 takes a dashed form, else hours, minutes, seconds of the value in
    // ms, each in two digits)
    // DC-DEFAULT: CLI-1970 (proposed) both texts are DeCombat's own (`--:--:--`, `hh:mm:ss`), not the 2009 strings
    pub fn lifetime_text(&self) -> String {
        let ms = self.lifetime_ms as i32;
        if ms < 1 {
            return "--:--:--".into();
        }
        format!(
            "{:02}:{:02}:{:02}",
            ms / 3_600_000,
            ms % 3_600_000 / 60_000,
            ms % 60_000 / 1000
        )
    }
}

/// The panel on the HUD: the message, the banner and when it opens.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CoopResultPanel {
    pub msg: CoopResultMsg,
    pub banner: Option<usize>,
    pub open_at: u32,
}

/// 0x46 in class 5: the panel opens `panel_ms` after the message (a stage that selects no banner keeps the
/// previous one).
// DISASM: cshell+0x4a9bb (class 5: cshell+0x76db0(1, panel_ms)); cshell+0x76db0 (armed: now, delay), cshell+0x791e0
// (opens once the delay passed, cshell+0x76bb0(1))
pub fn on_result(s: &mut HudState, msg: &CoopResultMsg, now: u32) {
    let banner = banner_of(msg.stage).or(s.coop_result.as_ref().and_then(|p| p.banner));
    s.coop_result = Some(CoopResultPanel {
        msg: msg.clone(),
        banner,
        open_at: now.saturating_add(msg.panel_ms),
    });
}

/// A digit row: first digit's top-left and the step to the next (added to the digit's width).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Row {
    pub first: [i32; 2],
    pub offset: [i32; 2],
}

/// The panel's layout keys.
#[derive(Debug, Clone, PartialEq)]
pub struct CoopResultLayout {
    pub first_ms: u32,
    pub step_ms: u32,
    /// Complete, failed, timed out: texture and size; centred on the screen at `banner_y`.
    pub banners: [Option<(String, [i32; 2])>; 3],
    pub banner_y: i32,
    /// Labels: mission score, kills, survival score, time score, the time's colon, the "x" of the multiplier.
    pub labels: [Option<Img>; 6],
    pub total_label: Option<Img>,
    /// The mode picture form (one `%d`), place and size.
    pub mode: Option<(String, [i32; 2], [i32; 2])>,
    /// The digit form (one `%d`) and size of every row but the total.
    pub digit: Option<(String, [i32; 2])>,
    pub lives_at: Option<[i32; 2]>,
    pub kills: Option<Row>,
    pub minutes: Option<Row>,
    pub seconds: Option<Row>,
    pub mission: Option<Row>,
    pub survive: Option<Row>,
    pub time: Option<Row>,
    /// The total's digit form and size, and its row.
    pub total_digit: Option<(String, [i32; 2])>,
    pub total: Option<Row>,
    /// The names' first line and line step, and their style.
    pub names_at: [i32; 2],
    pub names_step: i32,
    pub names_style: TextStyle,
}

// label slots
const MISSION: usize = 0;
const KILL: usize = 1;
const SURVIVE: usize = 2;
const TIME: usize = 3;
const COLON: usize = 4;
const TIMES: usize = 5;

impl CoopResultLayout {
    /// From the co-op section.
    // EVIDENCE: cshell+0x77400 (show times cshell+0x77429 / 0x77449; banners and labels cshell+0x77471..0x775bc;
    // total label cshell+0x776df..0x77730; mode picture cshell+0x778e1..0x77941; digit form, size and the
    // multiplier's place cshell+0x7799d..0x77a01; rows cshell+0x77a61..0x77e33; total digits cshell+0x77ee2..
    // 0x77f6b)
    pub fn load(v: &HudView<'_>) -> Self {
        let own = Self::fallback();
        let text = |k: K| v.text(k).map(str::to_string);
        let img = |t: K, p: K, r: K| {
            Some(Img {
                tex: text(t)?,
                pos: v.pair(p)?,
                size: v.pair(r)?,
            })
        };
        let row = |f: K, o: K| {
            Some(Row {
                first: v.pair(f)?,
                offset: v.pair(o).unwrap_or_default(),
            })
        };
        let banner = |t: K, r: K| Some((text(t)?, v.pair(r)?));
        let ms = |k: K, d: u32| v.int(k).map_or(d, |n| n.max(0) as u32);
        CoopResultLayout {
            first_ms: ms(K::CoopResultFirstMs, own.first_ms),
            step_ms: ms(K::CoopResultStepMs, own.step_ms),
            banners: [
                banner(K::CoopResultCompleteTex, K::CoopResultCompleteRect),
                banner(K::CoopResultFailedTex, K::CoopResultFailedRect),
                banner(K::CoopResultTimeOutTex, K::CoopResultTimeOutRect),
            ],
            banner_y: v
                .pair(K::CoopResultBannerPos)
                .map_or(own.banner_y, |p| p[1]),
            labels: [
                img(
                    K::CoopResultMissionLabelTex,
                    K::CoopResultMissionLabelPos,
                    K::CoopResultMissionLabelRect,
                ),
                img(
                    K::CoopResultKillLabelTex,
                    K::CoopResultKillLabelPos,
                    K::CoopResultKillLabelRect,
                ),
                img(
                    K::CoopResultSurviveLabelTex,
                    K::CoopResultSurviveLabelPos,
                    K::CoopResultSurviveLabelRect,
                ),
                img(
                    K::CoopResultTimeLabelTex,
                    K::CoopResultTimeLabelPos,
                    K::CoopResultTimeLabelRect,
                ),
                img(
                    K::CoopResultColonTex,
                    K::CoopResultColonPos,
                    K::CoopResultColonRect,
                ),
                img(
                    K::CoopResultTimesTex,
                    K::CoopResultTimesPos,
                    K::CoopResultTimesRect,
                ),
            ],
            total_label: img(
                K::CoopResultTotalLabelTex,
                K::CoopResultTotalLabelPos,
                K::CoopResultTotalLabelRect,
            ),
            mode: (|| {
                Some((
                    text(K::CoopModeImgTex)?,
                    v.pair(K::CoopResultModePos)?,
                    v.pair(K::CoopModeImgRect)?,
                ))
            })(),
            digit: (|| {
                Some((
                    text(K::CoopResultDigitTex)?,
                    v.pair(K::CoopResultDigitRect)?,
                ))
            })(),
            lives_at: v.pair(K::CoopResultLivesPos),
            kills: row(K::CoopResultKillsFirstPos, K::CoopResultKillsOffset),
            minutes: row(K::CoopResultMinutesFirstPos, K::CoopResultMinutesOffset),
            seconds: row(K::CoopResultSecondsFirstPos, K::CoopResultSecondsOffset),
            mission: row(K::CoopResultMissionFirstPos, K::CoopResultMissionOffset),
            survive: row(K::CoopResultSurviveFirstPos, K::CoopResultSurviveOffset),
            time: row(K::CoopResultTimeScoreFirstPos, K::CoopResultTimeScoreOffset),
            total_digit: (|| {
                Some((
                    text(K::CoopResultTotalDigitTex)?,
                    v.pair(K::CoopResultTotalRect)?,
                ))
            })(),
            total: row(K::CoopResultTotalFirstPos, K::CoopResultTotalOffset),
            ..own
        }
    }

    /// Without the ROM: no pictures; the numbers as text lines of our own (see [`fallback_lines`]).
    // DC-DEFAULT: CLI-1965 (proposed) 2000 ms before the first line, 1000 ms per step
    pub fn fallback() -> Self {
        CoopResultLayout {
            first_ms: 2000,
            step_ms: 1000,
            banners: [None, None, None],
            banner_y: 200,
            labels: [None, None, None, None, None, None],
            total_label: None,
            mode: None,
            digit: None,
            lives_at: None,
            kills: None,
            minutes: None,
            seconds: None,
            mission: None,
            survive: None,
            time: None,
            total_digit: None,
            total: None,
            // DISASM: cshell+0x79f00 (each name line at (0x25c, 0x28a + 0x16 * i)); the font of that text control
            // is not traced
            names_at: [0x25c, 0x28a],
            names_step: 0x16,
            names_style: TextStyle {
                font: -1,
                colour: [255, 255, 255, 255],
                size: None,
            },
        }
    }

    fn has_pictures(&self) -> bool {
        self.banners.iter().any(Option::is_some) || self.digit.is_some()
    }
}

/// The value a step shows `u` ms into it: counted up from 0 over `step - 50` ms, then whole.
pub fn counted(value: u32, u: u32, step: u32) -> u32 {
    let span = step.saturating_sub(COUNT_END_MS);
    if u >= span || span == 0 {
        return value;
    }
    (u64::from(value) * u64::from(u) / u64::from(span)) as u32
}

/// The `n` digits of `v`, most significant first (each `(v / 10^k) % 10`), with `hide_zeros` the leading zeros
/// hidden (the last digit always shows).
// DISASM: cshell+0x783d0 (kills, 3), cshell+0x787f0 / 0x78970 / 0x78af0 / 0x78c70 (8): a zero before the first
// other digit is hidden except the last; cshell+0x78550 / 0x786a0 (minutes, seconds, 2): every digit shown
pub fn digits(v: u32, n: usize, hide_zeros: bool) -> Vec<Option<u32>> {
    let mut seen = false;
    (0..n)
        .rev()
        .map(|k| {
            let d = (u64::from(v) / 10u64.pow(k as u32) % 10) as u32;
            if d != 0 {
                seen = true;
            }
            (!hide_zeros || seen || d != 0 || k == 0).then_some(d)
        })
        .collect()
}

/// The panel at `s.now_ms` (class 5 only, once open).
// DISASM: cshell+0x791e0 (t = now - open; F = first time, D = step: the mode picture after F; at F + D the
// mission and kill labels and rows; at F + 2D the survival label, the "x", the multiplier and the survival row; at
// F + 3D the time label, the colon, minutes, seconds and the time row; at F + 4D the total label and row; at F + 5D
// the names and the title; each part stays), cshell+0x79060 (draw: banner, total label, labels, mode picture,
// multiplier, digits; the names and title only under banner 0)
// DC-DEFAULT: CLI-1965 (proposed) the banner and the total label are drawn at full size from their step (the 2009
// zoom-in from scale 10, cshell+0x76bb0 / 0x791e0, is not reproduced); the title and text are not drawn
pub fn draw(out: &mut Vec<DrawItem>, l: &CoopResultLayout, s: &HudState) {
    if s.mode_class != Some(COOP_CLASS) {
        return;
    }
    let Some(p) = &s.coop_result else {
        return;
    };
    if s.now_ms < p.open_at {
        return;
    }
    let t = s.now_ms - p.open_at;
    let (f, d) = (l.first_ms, l.step_ms.max(1));
    let step = |k: u32| t >= f + k * d;
    let into = |k: u32| t.saturating_sub(f + k * d);
    let m = &p.msg;
    if let Some((tex, size)) = p.banner.and_then(|b| l.banners[b].as_ref()) {
        out.push(picture(
            tex,
            [(SCREEN_W - size[0]) / 2, l.banner_y],
            *size,
            255,
        ));
    }
    if !l.has_pictures() {
        fallback_lines(out, l, p, t);
        return;
    }
    if step(4) {
        if let Some(i) = &l.total_label {
            out.push(picture(&i.tex, i.pos, i.size, 255));
        }
    }
    let shown_labels: &[(usize, u32)] = &[
        (MISSION, 1),
        (KILL, 1),
        (SURVIVE, 2),
        (TIMES, 2),
        (TIME, 3),
        (COLON, 3),
    ];
    for &(i, k) in shown_labels {
        if let (true, Some(img)) = (step(k), &l.labels[i]) {
            out.push(picture(&img.tex, img.pos, img.size, 255));
        }
    }
    // DISASM: cshell+0x791e0 (the mode picture shown when F < t), cshell+0x76df0 (its form filled with the 0x7d
    // `goal`, GAME_MESSAGES_2009_S2C.md §3.2 row 0x7d)
    if t > f {
        if let (Some((form, at, size)), Some(goal)) = (&l.mode, s.goal) {
            out.push(picture(
                &form.replacen("%d", &goal.to_string(), 1),
                *at,
                *size,
                255,
            ));
        }
    }
    let Some((form, size)) = &l.digit else {
        return;
    };
    let row = |out: &mut Vec<DrawItem>,
               r: Option<Row>,
               ds: &[Option<u32>],
               form: &str,
               size: [i32; 2]| {
        let Some(r) = r else {
            return;
        };
        let mut at = r.first;
        for d in ds {
            if let Some(d) = d {
                out.push(picture(
                    &form.replacen("%d", &d.to_string(), 1),
                    at,
                    size,
                    255,
                ));
            }
            at = [at[0] + r.offset[0] + size[0], at[1] + r.offset[1]];
        }
    };
    if step(1) {
        let u = into(1);
        row(
            out,
            l.kills,
            &digits(counted(m.values[1], u, d), 3, true),
            form,
            *size,
        );
        row(
            out,
            l.mission,
            &digits(counted(m.mission(), u, d), 8, true),
            form,
            *size,
        );
    }
    if step(2) {
        let u = into(2);
        if let Some(at) = l.lives_at {
            let n = counted(m.values[2], u, d) % 10;
            out.push(picture(
                &form.replacen("%d", &n.to_string(), 1),
                at,
                *size,
                255,
            ));
        }
        row(
            out,
            l.survive,
            &digits(counted(m.values[4], u, d), 8, true),
            form,
            *size,
        );
    }
    if step(3) {
        let u = into(3);
        let secs = counted(m.values[5], u, d) / 1000;
        row(out, l.minutes, &digits(secs / 60, 2, false), form, *size);
        row(out, l.seconds, &digits(secs % 60, 2, false), form, *size);
        row(
            out,
            l.time,
            &digits(counted(m.values[3], u, d), 8, true),
            form,
            *size,
        );
    }
    if step(4) {
        if let Some((tform, tsize)) = &l.total_digit {
            row(out, l.total, &digits(m.values[0], 8, true), tform, *tsize);
        }
    }
    if step(5) && p.banner == Some(0) {
        names(out, l, m);
    }
}

fn names(out: &mut Vec<DrawItem>, l: &CoopResultLayout, m: &CoopResultMsg) {
    for (i, n) in m.names.iter().enumerate() {
        out.push(DrawItem::Label {
            style: l.names_style,
            pos: [
                l.names_at[0] as f32,
                (l.names_at[1] + l.names_step * i as i32) as f32,
            ],
            text: n.clone(),
            anchor: [0.0, 0.0],
        });
    }
}

/// Without the ROM's pictures: one centred text line per step (our own words), then the names.
// DC-DEFAULT: CLI-1965 (proposed)
fn fallback_lines(out: &mut Vec<DrawItem>, l: &CoopResultLayout, p: &CoopResultPanel, t: u32) {
    let (f, d) = (l.first_ms, l.step_ms.max(1));
    let m = &p.msg;
    let head = match p.banner {
        Some(0) => "MISSION COMPLETE",
        Some(1) => "MISSION FAILED",
        Some(2) => "TIME OUT",
        _ => "",
    };
    let secs = m.values[5] / 1000;
    let lines = [
        (0, head.to_string()),
        (
            1,
            format!("KILLS {}   MISSION {}", m.values[1], m.mission()),
        ),
        (
            2,
            format!("LIVES x{}   SURVIVAL {}", m.values[2], m.values[4]),
        ),
        (
            3,
            format!(
                "TIME {:02}:{:02}   TIME SCORE {}",
                secs / 60,
                secs % 60,
                m.values[3]
            ),
        ),
        (4, format!("TOTAL {}", m.values[0])),
    ];
    for (k, text) in lines {
        if (k == 0 || t >= f + k * d) && !text.is_empty() {
            out.push(DrawItem::Label {
                style: l.names_style,
                pos: [512.0, (l.banner_y + 40 + 30 * k as i32) as f32],
                text,
                anchor: [0.5, 0.0],
            });
        }
    }
    if t >= f + 5 * d && p.banner == Some(0) {
        names(out, l, m);
    }
}

impl Default for CoopResultLayout {
    fn default() -> Self {
        CoopResultLayout::fallback()
    }
}

/// Whether the panel changes on screen at `now`: from 0x46 until one step after the names (the HUD recomposes).
pub fn moving(s: &HudState, now: u32, l: &CoopResultLayout) -> bool {
    s.mode_class == Some(COOP_CLASS)
        && s.coop_result
            .as_ref()
            .is_some_and(|p| now <= p.open_at.saturating_add(l.first_ms + 6 * l.step_ms.max(1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::compose::{Tex, TextureSource};
    use crate::hud::state::HudEvent;

    fn coop(now: u32) -> HudState {
        HudState {
            life_state: 1,
            own_pid: Some(0),
            mode_class: Some(5),
            now_ms: now,
            goal: Some(1),
            ..HudState::default()
        }
    }

    fn msg(stage: u8) -> CoopResultMsg {
        CoopResultMsg {
            stage,
            values: [1234, 7, 2, 100, 30, 125_000],
            names: vec!["alpha".into(), "beta".into()],
            panel_ms: 500,
            ..Default::default()
        }
    }

    fn result(m: CoopResultMsg) -> HudEvent {
        HudEvent::RoundResult {
            round_secs: 125,
            win_team: 1,
            wins: [0, 0],
            coop: Some(Box::new(m)),
        }
    }

    /// A picture layout like the ROM's: banners "ban0..2", labels "lab0..5", total label, mode "mode%d", digits
    /// "dig%d" 10 x 20 (row step +2), total digits "tot%d" 20 x 30.
    fn layout() -> CoopResultLayout {
        let img = |t: &str, x, y| {
            Some(Img {
                tex: t.into(),
                pos: [x, y],
                size: [40, 20],
            })
        };
        let row = |x, y| {
            Some(Row {
                first: [x, y],
                offset: [2, 0],
            })
        };
        CoopResultLayout {
            first_ms: 1000,
            step_ms: 500,
            banners: [
                Some(("ban0".into(), [400, 60])),
                Some(("ban1".into(), [300, 60])),
                Some(("ban2".into(), [200, 60])),
            ],
            banner_y: 100,
            labels: [
                img("lab0", 100, 300),
                img("lab1", 100, 260),
                img("lab2", 100, 340),
                img("lab3", 100, 380),
                img("lab4", 640, 380),
                img("lab5", 600, 340),
            ],
            total_label: img("totlab", 100, 450),
            mode: Some(("mode%d".into(), [700, 200], [64, 64])),
            digit: Some(("dig%d".into(), [10, 20])),
            lives_at: Some([620, 340]),
            kills: row(400, 260),
            minutes: row(600, 380),
            seconds: row(660, 380),
            mission: row(400, 300),
            survive: row(400, 340),
            time: row(400, 380),
            total_digit: Some(("tot%d".into(), [20, 30])),
            total: row(400, 450),
            ..CoopResultLayout::fallback()
        }
    }

    fn texs(out: &[DrawItem]) -> Vec<String> {
        out.iter()
            .filter_map(|i| match i {
                DrawItem::Image { tex, .. } => Some(tex.clone()),
                _ => None,
            })
            .collect()
    }

    fn at(l: &CoopResultLayout, s: &HudState) -> Vec<DrawItem> {
        let mut out = Vec::new();
        draw(&mut out, l, s);
        out
    }

    /// CLI-1970: the co-op row values follow their writers in arrival order: a full 0x6b (`m2`, `m3`, `m4`), 0xd7
    /// sub 1 (the total), the 0x65 co-op block (combo, total, lifetime); the result rows carry them, and the
    /// intro's caption becomes the result's operation title.
    #[test]
    fn coop_row_values_follow_their_messages() {
        use dc_botclient::shell::{RosterRecord, SummaryRow};
        let mut s = coop(0);
        s.apply(
            &HudEvent::Roster(RosterRecord {
                name: "me".into(),
                pid: 0,
                team: 1,
                mode_m2: 50,
                mode_m3: 9000,
                mode_m4: 30,
                complete: true,
                ..RosterRecord::default()
            }),
            0,
            0.0,
        );
        let v = s.coop_rows[&0];
        assert_eq!((v.total, v.lifetime_ms, v.kill_score, v.combo), (50, 9000, 30, 0));
        s.apply(
            &HudEvent::CoopPoints {
                pid: 0,
                gained: 10,
                total: 60,
                record: true,
            },
            10,
            0.0,
        );
        assert_eq!(s.coop_rows[&0].total, 60);
        s.apply(
            &HudEvent::Summary(SummaryRow {
                pid: 0,
                coop: Some([4, 9, 75, 120_000]),
                ..SummaryRow::default()
            }),
            20,
            0.0,
        );
        let v = s.coop_rows[&0];
        assert_eq!((v.total, v.lifetime_ms, v.kill_score, v.combo), (75, 120_000, 30, 4));
        s.intro_block = Some(crate::hud::msgs::IntroBlock {
            caption: Some("op.dtx".into()),
            ..Default::default()
        });
        s.apply(
            &HudEvent::ResultScreen {
                flag: false,
                value: 0,
            },
            30,
            0.0,
        );
        let r = crate::matchexit::MatchResult::from_hud(&s).expect("result");
        assert_eq!(r.operation.as_deref(), Some("op.dtx"));
        assert_eq!(r.rows[0].coop, v);
    }

    #[test]
    fn digits_hide_leading_zeros_and_count_up() {
        assert_eq!(digits(7, 3, true), vec![None, None, Some(7)]);
        assert_eq!(digits(0, 3, true), vec![None, None, Some(0)]);
        assert_eq!(digits(105, 3, true), vec![Some(1), Some(0), Some(5)]);
        assert_eq!(digits(5, 2, false), vec![Some(0), Some(5)]);
        assert_eq!(
            digits(123_456_789, 8, true).len(),
            8,
            "the top digit is dropped"
        );
        assert_eq!(counted(900, 0, 500), 0);
        assert_eq!(counted(900, 225, 500), 450);
        assert_eq!(counted(900, 450, 500), 900);
        assert_eq!(banner_of(2), Some(0));
        assert_eq!(banner_of(4), Some(1));
        assert_eq!(banner_of(5), Some(2));
        assert_eq!(banner_of(1), None);
    }

    /// CLI-1965: the panel opens `panel_ms` after 0x46 with the stage's banner centred; the mode picture after the
    /// first time; then kills + mission, the multiplier + survival, the time + time score, the total, and the
    /// names (complete only) one step after another; 0x45 closes it; another class draws nothing.
    #[test]
    fn the_panel_steps_through_its_rows() {
        let l = layout();
        let mut s = coop(0);
        s.apply(&result(msg(2)), 10_000, 0.0);
        s.now_ms = 10_400;
        assert!(at(&l, &s).is_empty(), "before the panel time");
        assert!(moving(&s, 10_400, &l));
        s.now_ms = 10_500;
        let out = at(&l, &s);
        assert_eq!(texs(&out), vec!["ban0"]);
        match &out[0] {
            DrawItem::Image { dst, .. } => assert_eq!(*dst, [312.0, 100.0, 400.0, 60.0]),
            o => panic!("{o:?}"),
        }
        // open + F (1000) + a little: the mode picture of goal 1
        s.now_ms = 10_500 + 1001;
        assert_eq!(texs(&at(&l, &s)), vec!["ban0", "mode1"]);
        // first step done: kills 7 (one digit), mission 1234 - 30 - 100 = 1104
        s.now_ms = 10_500 + 1000 + 500 + 450;
        let t = texs(&at(&l, &s));
        assert!(
            t.starts_with(&["ban0".into(), "lab0".into(), "lab1".into(), "mode1".into()]),
            "{t:?}"
        );
        assert_eq!(
            t[4..].to_vec(),
            vec!["dig7", "dig1", "dig1", "dig0", "dig4"],
            "kills then mission"
        );
        // half-way through the first step the values count up
        s.now_ms = 10_500 + 1000 + 500 + 225;
        let t = texs(&at(&l, &s));
        assert_eq!(
            t[4..].to_vec(),
            vec!["dig3", "dig5", "dig5", "dig2"],
            "7/2, 1104/2"
        );
        // time step: 125 s -> 02 : 05
        s.now_ms = 10_500 + 1000 + 1500 + 450;
        let t = texs(&at(&l, &s));
        assert!(t.contains(&"lab3".to_string()) && t.contains(&"lab4".to_string()));
        let all = at(&l, &s);
        let minutes: Vec<String> = all
            .iter()
            .filter_map(|i| match i {
                DrawItem::Image { tex, dst, .. }
                    if tex.starts_with("dig") && dst[1] == 380.0 && dst[0] >= 600.0 =>
                {
                    Some(tex.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(minutes, vec!["dig0", "dig2", "dig0", "dig5"]);
        // the total (no count) and then the names
        s.now_ms = 10_500 + 1000 + 2000;
        let t = texs(&at(&l, &s));
        assert!(t.contains(&"totlab".to_string()));
        assert_eq!(
            t.iter()
                .filter(|x| x.starts_with("tot") && *x != "totlab")
                .count(),
            4
        );
        assert!(!at(&l, &s)
            .iter()
            .any(|i| matches!(i, DrawItem::Label { .. })));
        s.now_ms = 10_500 + 1000 + 2500;
        let names: Vec<_> = at(&l, &s)
            .into_iter()
            .filter_map(|i| match i {
                DrawItem::Label { text, pos, .. } => Some((text, pos)),
                _ => None,
            })
            .collect();
        assert_eq!(
            names,
            vec![
                ("alpha".into(), [604.0, 650.0]),
                ("beta".into(), [604.0, 672.0])
            ]
        );
        // a failed mission: banner 1, no names; a stage without a banner keeps it
        let mut f = coop(0);
        f.apply(&result(msg(3)), 0, 0.0);
        f.now_ms = 20_000;
        let out = at(&l, &f);
        assert_eq!(texs(&out)[0], "ban1");
        assert!(!out.iter().any(|i| matches!(i, DrawItem::Label { .. })));
        f.apply(&result(msg(1)), 20_000, 0.0);
        f.now_ms = 21_000;
        assert_eq!(texs(&at(&l, &f))[0], "ban1");
        // 0x45 closes; another class draws nothing
        let mut o = f.clone();
        o.mode_class = Some(1);
        assert!(at(&l, &o).is_empty());
        f.apply(&HudEvent::MatchBegin(Box::default()), 30_000, 0.0);
        assert_eq!(f.coop_result, None);
        // 0x48 closes it too (the 2009 client's cshell+0x76db0(0, 0)); 0x41 does not
        let mut g = coop(0);
        g.apply(&result(msg(2)), 0, 0.0);
        g.apply(&HudEvent::ClockStop(3), 100, 0.0);
        assert!(g.coop_result.is_some());
        g.apply(&HudEvent::RoundClose(3), 200, 0.0);
        assert_eq!(g.coop_result, None);
    }

    /// CLI-1965: the headless frame (CPU compositor) at 1024 x 768 and 2560 x 1440: the complete banner opaque in
    /// its centred place, then the total digits; before the panel time nothing there.
    #[test]
    fn a_headless_frame_shows_the_banner_then_the_total() {
        use crate::testkit::synth_font;
        struct Solid;
        impl TextureSource for Solid {
            fn load(&mut self, path: &str) -> Option<Tex> {
                let c = if path.starts_with("ban") {
                    [0, 200, 0, 255]
                } else if path.starts_with("tot") {
                    [200, 0, 200, 255]
                } else {
                    [0, 0, 200, 255]
                };
                Some(Tex {
                    width: 8,
                    height: 8,
                    rgba: (0..64).flat_map(|_| c).collect(),
                })
            }
        }
        for (w, h) in [(1024u32, 768u32), (2560, 1440)] {
            let mut hud = crate::hud::Hud::fallback(w, h, Some((synth_font(), 0)));
            hud.assets.textures = Box::new(Solid);
            hud.layout.top.coop_result = layout();
            let (sx, sy) = (w as f32 / 1024.0, h as f32 / 768.0);
            let mut s = coop(0);
            s.apply(&result(msg(2)), 1000, 0.0);
            let px = |img: &crate::overlay::text::RgbaImage, x: f32, y: f32| {
                img.pixel((x * sx) as u32, (y * sy) as u32)
            };
            s.now_ms = 1400;
            assert_eq!(
                hud.render(&s)
                    .pixel((512.0 * sx) as u32, (130.0 * sy) as u32)[..3],
                [0, 0, 0]
            );
            s.now_ms = 1600;
            let img = hud.render(&s);
            assert_eq!(
                px(&img, 512.0, 130.0),
                [0, 200, 0, 255],
                "{w}x{h}: the banner"
            );
            s.now_ms = 1500 + 1000 + 2000 + 10;
            let img = hud.render(&s);
            // total 1234 in eight places 22 apart from x 400: the four leading zeros hidden, the digits from the fifth
            assert_eq!(
                px(&img, 410.0, 465.0)[..3],
                [0, 0, 0],
                "{w}x{h}: a hidden zero"
            );
            assert_eq!(
                px(&img, 498.0, 465.0),
                [200, 0, 200, 255],
                "{w}x{h}: the total's first digit"
            );
            assert_eq!(
                px(&img, 498.0 + 66.0, 465.0),
                [200, 0, 200, 255],
                "{w}x{h}: its fourth"
            );
        }
    }

    /// CLI-1965 with the user's ROM: every key of the panel resolves, every picture of a completed mission loads,
    /// and the frame shows the banner and the total opaque. Skipped without CA_ROM.
    #[test]
    fn rom_result_keys_resolve_and_draw() {
        let Ok(rom) = std::env::var("CA_ROM") else {
            println!("skipped: CA_ROM unset");
            return;
        };
        for (w, h) in [(1024u32, 768u32), (2560, 1440)] {
            let mut hud =
                crate::hud::Hud::from_rom(std::path::Path::new(&rom), w, h, None).expect("ROM HUD");
            let l = hud.layout.top.coop_result.clone();
            println!("first {} ms, step {} ms", l.first_ms, l.step_ms);
            assert!(l.step_ms > 50, "{l:?}");
            assert!(l.banners.iter().all(Option::is_some), "{l:?}");
            assert!(l.labels.iter().all(Option::is_some), "{l:?}");
            assert!(l.total_label.is_some() && l.mode.is_some() && l.lives_at.is_some());
            for r in [
                l.kills, l.minutes, l.seconds, l.mission, l.survive, l.time, l.total,
            ] {
                assert!(r.is_some(), "{l:?}");
            }
            let (form, _) = l.digit.clone().expect("digit form");
            let (tform, _) = l.total_digit.clone().expect("total form");
            assert_eq!(form.matches("%d").count(), 1);
            assert_eq!(tform.matches("%d").count(), 1);
            let mut pics: Vec<String> = l.banners.iter().flatten().map(|b| b.0.clone()).collect();
            pics.extend(l.labels.iter().flatten().map(|i| i.tex.clone()));
            pics.extend(l.total_label.iter().map(|i| i.tex.clone()));
            pics.extend((0..10).map(|d| form.replacen("%d", &d.to_string(), 1)));
            pics.extend((0..10).map(|d| tform.replacen("%d", &d.to_string(), 1)));
            for t in &pics {
                assert!(hud.assets.texture(t).is_some(), "texture {t}");
            }
            let mut s = coop(0);
            s.apply(&result(msg(2)), 0, 0.0);
            s.now_ms = 500 + l.first_ms + 5 * l.step_ms;
            let img = hud.render(&s);
            let (sx, sy) = (w as f32 / 1024.0, h as f32 / 768.0);
            let opaque = |r: [i32; 4]| {
                let (x0, y0) = ((r[0] as f32 * sx) as u32, (r[1] as f32 * sy) as u32);
                let (x1, y1) = (
                    ((r[0] + r[2]) as f32 * sx) as u32,
                    ((r[1] + r[3]) as f32 * sy) as u32,
                );
                (y0..y1.min(h))
                    .flat_map(|y| (x0..x1.min(w)).map(move |x| (x, y)))
                    .filter(|&(x, y)| img.pixel(x, y)[3] > 200)
                    .count()
            };
            let (_, bs) = l.banners[0].clone().unwrap();
            assert!(
                opaque([(1024 - bs[0]) / 2, l.banner_y, bs[0], bs[1]]) > 10,
                "{w}x{h}: the banner"
            );
            let tr = l.total.unwrap();
            let ts = l.total_digit.as_ref().unwrap().1;
            assert!(
                opaque([tr.first[0], tr.first[1], ts[0] * 8, ts[1]]) > 10,
                "{w}x{h}: the total"
            );
        }
    }
}
