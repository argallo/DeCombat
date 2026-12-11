"""Reader of the game server's match recordings (DSV-671..674, our own design; the format: docs/MATCH_RECORDING.md).

A recording holds each player's in-game name and whether he is a bot, never an account number, login, address or
chat: a player is a number that means something only inside its file. Standard library only.

  python -I tools/match_recording.py info <file> [--json]
  python -I tools/match_recording.py heatmap <files...> --map <name> --out <csv> [--cells 64]
  python -I tools/match_recording.py stats <files...> [--bands 500,1500,3000] [--json] [--bots] [--contact-range 1200]
  python -I tools/match_recording.py compare <files...> [--style-map name=style,prefix*=style] [--style-file f] [--json]

`info`: the header, the players (number, name, bot, team), the duration, the samples and the drops.
`heatmap`: where the human players stood (alive samples) on a grid over the map's bounds (x across, z down).
`stats`: per human player: the accuracy, his accepted hit claims per shot, overall and by range band (a shot's range
is the distance to the nearest living foe in the last sample; a claim counts in the band of his last shot at or before
it), next to the old windowed number, the share of shots NEAR a hit (an accepted hit of his within
250 ms before to 50 ms after the shot: a burst marks two or three shots per hit, so it is not an accuracy), the time
between direction changes while fighting (a turn of the walking direction of more than 60 degrees at more than 50 units a
second, within 1.5 s of a shot or a hit of his or on him: median, p10, p90), the first hit to kill time (his first
accepted hit on the victim in that life to the death, over kills of two or more of his hits; a kill on one hit of his,
a one-shot kill or the last hit on a foe others had hurt, has no time and is counted apart as a one-hit kill) and the
engagement distance (his accepted hits, shooter to victim).
It adds: the share of those direction changes within 300 ms after a hit he took; the time from a first
contact (a foe enters the server's sight set while he saw no one) to his next shot (within 3 s: median, p10, p90);
the flat aim error of each shot (its direction against the line to the nearest living foe) by that foe's angular
speed across his view (under 10, 10..30, 30 deg/s and over). `--bots` takes every player, the bots too.
Record types 12 RELOAD, 13 HEALTH, 14 SOUND (a file without them says "not recorded") give per player
the reloads a minute and their shares (a foe in sight, within 2 s after his kill, with an empty magazine); his health at
the first shot of each fight (a shot with no shot of his and no hit on or by him in the 3 s before) and, each time it
fell under 40, whether he kept shooting (a shot of his within 2 s) and whether he broke line of sight (a foe was in his
sight set at that moment and his set was empty at some moment within 2 s); of the shots a foe fired within 2500 units
that he could not see, the share after which his view turned toward the sound (it was more than 20 degrees off the
sound's line, and came within 20 degrees of it within 1.5 s), next to its control: the same sound's place at moments
4 and 6 s before and after it with no foe shot near him within 1.5 s (the share his view came that near it anyway: a
moving player's view sweeps past bearings by itself) and the difference. The first contact to first shot comes twice:
every contact, and the near ones (the foe within `--contact-range` units, default 1200, at the contact and still in his
sight set at the shot). Each with its count. Type 15 (zoom) is not recorded.
`compare`: the people (players not flagged as bots) against the bots grouped by style (`--style-map`,
`--style-file`: `name=style` or `prefix*=style`; a bot no rule names is in the group `bots`): per measure the median,
the middle half and the count, and each bot group's median minus the people's in the people's own middle half (rates
by player-minute, times and angles pooled over events; shares pooled, their distance in points).
"""

import argparse
import bisect
import collections
import json
import math
import os
import struct
import sys
import textwrap

MAGIC = b"DCMR"
PLAYER, LEAVE, SAMPLE, SIGHT, SHOT, HIT, DEATH, SPAWN, THROW, OBJECTIVE, ROUND, TRAILER = (
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 0xFF)
RELOAD, HEALTH, SOUND = 12, 13, 14
SOUND_KINDS = {1: "step", 2: "shot", 3: "jump", 4: "land"}
BLOCK = struct.Struct("<BBBBH3f3fff")  # 38 bytes: one player in a sample
FLAG_BOT, FLAG_ALIVE, FLAG_FIRED = 1, 2, 8  # bit 4 (aiming down sights) is not written
STANCES = ("stand", "crouch", "air", "ladder")
NO_NUM = 0xFF


# a hostile or cut file ends as one clean line, never a traceback
MAX_BYTES = 256 * 1024 * 1024  # a 10-minute 12-player match is about 6 MB
MAX_CELLS = 1024
# the payload size after its u32 time of each fixed-size record kind
FIXED = {PLAYER: 3, LEAVE: 1, SHOT: 27, DEATH: 5, SPAWN: 17, THROW: 15, ROUND: 4, RELOAD: 4, HEALTH: 3, SOUND: 14}


class RecordingError(ValueError):
    """A file that is not a readable recording."""


def clean(text):
    """A header or record string for printing: control characters dropped."""
    return "".join(c for c in str(text) if c.isprintable())


def finite(v):
    try:
        return all(isinstance(x, (int, float)) and not isinstance(x, bool) and math.isfinite(x) for x in v)
    except TypeError:
        return False


class Recording:
    """One file: the header, the events and the samples; `cut` is true when the file ends inside a record, or a
    record is shorter than its kind needs (it is read up to there)."""

    def __init__(self, path):
        try:
            size = os.path.getsize(path)
        except OSError as e:
            raise RecordingError(f"{path}: {e.strerror or e}")
        if size > MAX_BYTES:
            raise RecordingError(f"{path}: {size} bytes, more than the {MAX_BYTES} a recording can be")
        with open(path, "rb") as f:
            data = f.read(MAX_BYTES + 1)
        if len(data) < 8 or data[:4] != MAGIC:
            raise RecordingError(f"{path}: not a match recording")
        version, n = struct.unpack_from("<HH", data, 4)
        if 8 + n > len(data):
            raise RecordingError(f"{path}: the header says {n} bytes, the file has {len(data) - 8} after its start")
        try:
            header = json.loads(data[8:8 + n].decode("utf-8"))
        except (UnicodeDecodeError, ValueError):
            raise RecordingError(f"{path}: the header is not JSON text")
        if not isinstance(header, dict):
            raise RecordingError(f"{path}: the header is not a JSON object")
        self.path = path
        self.version = version
        self.header = header
        self.players = {}  # num -> {"name": str, "bot": bool, "team": int}
        self.samples = []  # (t, [player dicts])
        self.events = []  # (kind, t, dict)
        self.trailer = None
        self.cut = False
        self._view = None
        at = 8 + n
        while at < len(data):
            if at + 3 > len(data):
                self.cut = True
                break
            kind = data[at]
            (ln,) = struct.unpack_from("<H", data, at + 1)
            body = data[at + 3:at + 3 + ln]
            if len(body) < ln or not self._take(kind, body):
                self.cut = True
                break
            at += 3 + ln

    def _take(self, kind, b):
        """Takes one record; False when its body is too short for its kind (the reading stops there)."""
        if kind == TRAILER:
            if len(b) < 16:
                return False
            s, ds, dr, end = struct.unpack_from("<IIII", b)
            nr = struct.unpack_from("<I", b, 16)[0] if len(b) >= 20 else 0
            capped = struct.unpack_from("<I", b, 20)[0] if len(b) >= 24 else 0
            self.trailer = {"samples": s, "dropped_samples": ds, "dropped_records": dr, "end_ms": end,
                            "players_not_recorded": nr, "capped": bool(capped)}
            return True
        if kind not in FIXED and kind not in (SAMPLE, SIGHT, HIT, OBJECTIVE):
            return True  # an unknown kind is skipped by its length (a newer writer)
        if len(b) < 4:
            return False
        (t,) = struct.unpack_from("<I", b)
        b = b[4:]
        if kind in FIXED and len(b) < FIXED[kind]:
            return False
        if kind == PLAYER:
            name = ""
            if len(b) >= 4:
                if len(b) < 4 + b[3]:
                    return False
                name = clean(b[4:4 + b[3]].decode("utf-8", "replace"))
            self.players[b[0]] = {"name": name, "bot": bool(b[1]), "team": b[2]}
        elif kind == SAMPLE:
            if len(b) < 1 or len(b) < 1 + b[0] * BLOCK.size:
                return False
            rows = []
            for i in range(b[0]):
                num, fl, team, st, w, px, py, pz, vx, vy, vz, yaw, pitch = BLOCK.unpack_from(b, 1 + i * BLOCK.size)
                rows.append({"num": num, "bot": bool(fl & FLAG_BOT), "alive": bool(fl & FLAG_ALIVE),
                             "fired": bool(fl & FLAG_FIRED), "team": team,
                             "stance": STANCES[st] if st < 4 else st, "weapon": None if w == 0xFFFF else w,
                             "pos": (px, py, pz), "vel": (vx, vy, vz), "yaw": yaw, "pitch": pitch})
            self.samples.append((t, rows))
        elif kind == SIGHT:
            if len(b) < 2:
                return False
            (n,) = struct.unpack_from("<H", b)
            if len(b) < 2 + 2 * n:
                return False
            self.events.append(("sight", t, {"pairs": [(b[2 + 2 * i], b[3 + 2 * i]) for i in range(n)]}))
        elif kind == LEAVE:
            self.events.append(("leave", t, {"num": b[0]}))
        elif kind == SHOT:
            w, dx, dy, dz, ox, oy, oz = struct.unpack_from("<H3f3f", b, 1)
            self.events.append(("shot", t, {"num": b[0], "weapon": w, "dir": (dx, dy, dz), "origin": (ox, oy, oz)}))
        elif kind == HIT:
            if len(b) < 11 or len(b) < 11 + b[10]:
                return False
            dmg, w = struct.unpack_from("<fH", b, 4)
            reason = clean(b[11:11 + b[10]].decode("ascii", "replace"))
            self.events.append(("hit", t, {"by": b[0], "victim": b[1], "zone": b[2], "accepted": bool(b[3]),
                                           "damage": dmg, "weapon": w, "reason": reason}))
        elif kind == DEATH:
            (w,) = struct.unpack_from("<H", b, 2)
            self.events.append(("death", t, {"victim": b[0], "killer": b[1], "weapon": w, "zone": b[4]}))
        elif kind == SPAWN:
            x, y, z, yaw = struct.unpack_from("<4f", b, 1)
            self.events.append(("spawn", t, {"num": b[0], "pos": (x, y, z), "yaw": yaw}))
        elif kind == THROW:
            w, x, y, z = struct.unpack_from("<H3f", b, 1)
            self.events.append(("throw", t, {"num": b[0], "weapon": w, "pos": (x, y, z)}))
        elif kind == OBJECTIVE:
            if len(b) < 2 or len(b) < 2 + b[1]:
                return False
            word = clean(b[2:2 + b[1]].decode("ascii", "replace"))
            self.events.append(("objective", t, {"num": b[0], "word": word, **act_extra(b)}))
        elif kind == RELOAD:
            (w,) = struct.unpack_from("<H", b, 1)
            self.events.append(("reload", t, {"num": b[0], "weapon": w, "empty": bool(b[3])}))
        elif kind == HEALTH:
            (hp,) = struct.unpack_from("<H", b, 1)
            self.events.append(("health", t, {"num": b[0], "hp": hp}))
        elif kind == SOUND:
            x, y, z = struct.unpack_from("<3f", b, 2)
            self.events.append(("sound", t, {"num": b[0], "what": SOUND_KINDS.get(b[1], b[1]), "pos": (x, y, z)}))
        elif kind == ROUND:
            (no,) = struct.unpack_from("<H", b, 1)
            self.events.append(("round_begin" if b[0] == 1 else "round_end", t, {"round": no, "win": b[3]}))
        return True

    def duration_ms(self):
        last = [t for t, _ in self.samples] + [t for _, t, _ in self.events]
        if self.trailer:
            last.append(self.trailer["end_ms"])
        return max(last) if last else 0

    def humans(self):
        return sorted(n for n, p in self.players.items() if not p["bot"])

    def has(self, kind):
        """Whether the file holds any event of this kind (a file of an older writer holds no reload, health or sound)."""
        return any(k == kind for k, _, _ in self.events)

    def view(self):
        """The function yaw -> flat unit direction (x, z) this file's samples use, found from its shots (the shot's
        direction against the shooter's yaw in the sample at or before it); the first of the eight usual forms when
        there are no shots."""
        if self._view is None:
            self._view = _fit_view(self)
        return self._view


VIEW_FORMS = {
    "sin,cos": lambda y: (math.sin(y), math.cos(y)),
    "-sin,cos": lambda y: (-math.sin(y), math.cos(y)),
    "sin,-cos": lambda y: (math.sin(y), -math.cos(y)),
    "-sin,-cos": lambda y: (-math.sin(y), -math.cos(y)),
    "cos,sin": lambda y: (math.cos(y), math.sin(y)),
    "cos,-sin": lambda y: (math.cos(y), -math.sin(y)),
    "-cos,sin": lambda y: (-math.cos(y), math.sin(y)),
    "-cos,-sin": lambda y: (-math.cos(y), -math.sin(y)),
}


def _fit_view(r):
    """See `Recording.view`. Yaw in degrees is told from radians by its size."""
    times = [t for t, _ in r.samples]
    pairs = []
    for k, t, e in r.events:
        if k != "shot" or not finite(e["dir"]) or len(pairs) >= 1500:
            continue
        i = bisect.bisect_right(times, t) - 1
        if i < 0 or t - times[i] > 60:
            continue
        p = next((x for x in r.samples[i][1] if x["num"] == e["num"]), None)
        if p and math.isfinite(p["yaw"]):
            pairs.append((p["yaw"], e["dir"]))
    default = VIEW_FORMS["sin,cos"]
    if not pairs:
        return default
    deg = max(abs(y) for y, _ in pairs) > 7.0
    best = None
    for name, f in VIEW_FORMS.items():
        errs = []
        for y, d in pairs:
            v = f(math.radians(y) if deg else y)
            a = flat_angle((v[0], 0.0, v[1]), d)
            if a is not None:
                errs.append(a)
        if errs:
            m = sorted(errs)[len(errs) // 2]
            if best is None or m < best[0]:
                best = (m, f)
    f = best[1] if best else default
    return (lambda y: f(math.radians(y))) if deg else f


def info(rec):
    dur = rec.duration_ms()
    counts = {}
    for k, _, _ in rec.events:
        counts[k] = counts.get(k, 0) + 1
    return {
        "file": rec.path, "version": rec.version, "header": rec.header,
        "players": [{"num": n, **p} for n, p in sorted(rec.players.items())],
        "duration_s": round(dur / 1000.0, 3), "samples": len(rec.samples),
        "sample_rate": round(len(rec.samples) / (dur / 1000.0), 2) if dur else 0.0,
        "events": counts, "trailer": rec.trailer, "cut": rec.cut,
        "dropped_samples": rec.trailer["dropped_samples"] if rec.trailer else None,
    }


def newer_line(d):
    """The info line for the record types 12..14 (counts, or "not recorded" for a file without them)."""
    ev = d["events"]
    names = (("reload", "reloads"), ("health", "health changes"), ("sound", "sounds"))
    got = [f"{n} {ev[k]}" for k, n in names if ev.get(k)]
    return ("  newer records: " + ", ".join(got) + "; zoom not recorded") if got else \
        "  reloads, health changes, sounds, zoom: not recorded"


def heatmap(recs, map_name, cells):
    use = [r for r in recs if str(r.header.get("map", "")).lower() == map_name.lower()]
    if not use:
        raise ValueError(f"no recording of map {map_name}")
    if not 1 <= cells <= MAX_CELLS:
        raise RecordingError(f"--cells must be 1..{MAX_CELLS}")
    b = use[0].header.get("bounds")
    if not isinstance(b, list) or len(b) != 6 or not finite(b) or b[3] <= b[0] or b[5] <= b[2]:
        raise RecordingError(f"{use[0].path}: the header's bounds are not six finite numbers (min x y z, max x y z)")
    x0, z0, x1, z1 = b[0], b[2], b[3], b[5]
    grid = [[0] * cells for _ in range(cells)]
    for r in use:
        for _, rows in r.samples:
            for p in rows:
                if p["bot"] or not p["alive"]:
                    continue
                if not finite(p["pos"]):
                    continue
                x, _, z = p["pos"]
                i = int((x - x0) / max(x1 - x0, 1e-6) * cells)
                j = int((z - z0) / max(z1 - z0, 1e-6) * cells)
                if 0 <= i < cells and 0 <= j < cells:
                    grid[j][i] += 1
    xs = [x0 + (i + 0.5) * (x1 - x0) / cells for i in range(cells)]
    zs = [z0 + (j + 0.5) * (z1 - z0) / cells for j in range(cells)]
    lines = ["z\\x," + ",".join(f"{x:.0f}" for x in xs)]
    for j, row in enumerate(grid):
        lines.append(f"{zs[j]:.0f}," + ",".join(str(c) for c in row))
    return "\n".join(lines) + "\n", len(use)


# ---- movement (how a player moves: jumps, air, stance, speed, stops, view turns, path shape, where he goes)
MOVE_FIGHT_MS = 1500          # a sample within this of his own shot or a hit on or by him is "in a fight"
MOVE_JUMP_VY = 100.0          # a jump: from the ground (stand / crouch) into the air rising faster than this (u/s)
MOVE_MOVING = 30.0            # flat speed above this (u/s) is moving; below it, standing
MOVE_STOP_MS = 500            # a stop: standing at least this long while alive
MOVE_HELD_DEG_S = 5.0         # the view is held still while it turns slower than this (deg/s)
MOVE_PATH_MS = 5000           # the path's straightness is taken over windows this long ...
MOVE_PATH_MIN = 100.0         # ... that made at least this much way
MOVE_GAP_MS = 250             # a gap between samples longer than this breaks a run
OVERLAP_CELL = 256.0          # the heat maps' cell for the overlap figure (units)
MOVE_PRESS_MS = 300           # pressed at a wall: over this long ...
MOVE_PRESS_MADE = 20.0        # ... the place made less than this (flat) ...
MOVE_PRESS_SPEED = 100.0      # ... while the velocity at both ends said moving faster than this the same way, on foot
MOVE_KNIFE = 0                # the weapon id of the knife (the melee weapon every loadout carries)
AIM_ON_DEG = 8.0              # the crosshair is on a seen foe within this (flat) ...
AIM_ON_RANGE = 1500.0         # ... and this distance
AIM_SWAP_MS = 1500            # a swap: a stretch on a foe with no shot, the next on another foe within this


def _wrap_deg(a):
    return (a + 180.0) % 360.0 - 180.0


def movement_stats(r, num, shots, hits):
    """How player `num` of recording `r` moved: counts and lists for `compare` (see MOVE_*). `shots`: his shot
    times; `hits`: the accepted hits (t, event) of the recording."""
    fight_t = sorted(list(shots) + [t for t, e in hits if num in (e["by"], e["victim"])])

    def in_fight(t):
        i = bisect.bisect_left(fight_t, t - MOVE_FIGHT_MS)
        return i < len(fight_t) and fight_t[i] <= t + MOVE_FIGHT_MS

    m = {"alive_ms": 0, "fight_ms": 0, "travel_ms": 0, "jumps_fight": 0, "jumps_travel": 0, "air": 0, "crouch": 0,
         "ladder": 0, "samples": 0, "speed": [], "stops": [], "turn": [], "held": 0, "turn_n": 0,
         "shots": 0, "shots_crouch": 0, "shots_air": 0, "straight": [], "pressed_ms": 0, "knife_travel": 0,
         "travel_n": 0, "hits_by": 0, "heads_by": 0}
    for _, e in hits:
        if e["by"] == num and e["victim"] != num:
            m["hits_by"] += 1
            m["heads_by"] += e.get("zone") == 1
    back = collections.deque()  # (t, sample) of the last MOVE_PRESS_MS
    prev = None
    stop_from = None
    win = []  # (t, pos) of the current path window
    stance_at = []
    for t, rows in r.samples:
        p = next((x for x in rows if x["num"] == num), None)
        if p is None or not p["alive"] or not finite(p["pos"]) or not finite(p["vel"]):
            if stop_from is not None and prev is not None and prev[0] - stop_from >= MOVE_STOP_MS:
                m["stops"].append(prev[0] - stop_from)
            prev, stop_from, win = None, None, []
            back.clear()
            continue
        stance_at.append((t, p["stance"]))
        fight = in_fight(t)
        m["samples"] += 1
        m["air"] += p["stance"] == "air"
        m["crouch"] += p["stance"] == "crouch"
        m["ladder"] += p["stance"] == "ladder"
        sp = math.hypot(p["vel"][0], p["vel"][2])
        if prev is not None and t - prev[0] <= MOVE_GAP_MS:
            dt = t - prev[0]
            m["alive_ms"] += dt
            m["fight_ms" if fight else "travel_ms"] += dt
            q = prev[1]
            if q["stance"] in ("stand", "crouch") and p["stance"] == "air" and p["vel"][1] > MOVE_JUMP_VY:
                m["jumps_fight" if fight else "jumps_travel"] += 1
            if not fight:
                m["travel_n"] += 1
                m["knife_travel"] += p.get("weapon") == MOVE_KNIFE
            # pressed at a wall: moving the same way at both ends of MOVE_PRESS_MS and next to no way made
            while back and back[0][0] < t - MOVE_PRESS_MS:
                back.popleft()
            if back and t - back[0][0] >= MOVE_PRESS_MS - 50 and p["stance"] in ("stand", "crouch"):
                o = back[0][1]
                so = math.hypot(o["vel"][0], o["vel"][2])
                made = math.hypot(p["pos"][0] - o["pos"][0], p["pos"][2] - o["pos"][2])
                same = sp > MOVE_PRESS_SPEED and so > MOVE_PRESS_SPEED and                     (p["vel"][0] * o["vel"][0] + p["vel"][2] * o["vel"][2]) / (sp * so) > 0.8
                if same and made < MOVE_PRESS_MADE:
                    m["pressed_ms"] += dt
            if not fight and dt > 0:
                rate = abs(_wrap_deg(math.degrees(p["yaw"] - q["yaw"]))) * 1000.0 / dt
                m["turn"].append(rate)
                m["turn_n"] += 1
                m["held"] += rate < MOVE_HELD_DEG_S
        else:
            win = []
            stop_from = None
            back.clear()
        back.append((t, p))
        if sp > MOVE_MOVING:
            m["speed"].append(sp)
            if stop_from is not None and prev is not None and prev[0] - stop_from >= MOVE_STOP_MS:
                m["stops"].append(prev[0] - stop_from)
            stop_from = None
        elif stop_from is None:
            stop_from = t
        win.append((t, p["pos"]))
        if win[-1][0] - win[0][0] >= MOVE_PATH_MS:
            path = sum(math.hypot(b[1][0] - a[1][0], b[1][2] - a[1][2]) for a, b in zip(win, win[1:]))
            made = math.hypot(win[-1][1][0] - win[0][1][0], win[-1][1][2] - win[0][1][2])
            if path >= MOVE_PATH_MIN and made > 1.0:
                m["straight"].append(path / made)
            win = [win[-1]]
        prev = (t, p)
    if stop_from is not None and prev is not None and prev[0] - stop_from >= MOVE_STOP_MS:
        m["stops"].append(prev[0] - stop_from)
    ts = [t for t, _ in stance_at]
    for st in shots:
        i = bisect.bisect_right(ts, st) - 1
        if i < 0 or st - ts[i] > MOVE_GAP_MS:
            continue
        m["shots"] += 1
        m["shots_crouch"] += stance_at[i][1] == "crouch"
        m["shots_air"] += stance_at[i][1] == "air"
    return m


TRIGGER_BURST_MS = 250       # shots this close together are one burst
TRIGGER_HOLD_MS = (150, 1000)  # "between shots": this long after his last shot and before his next


def trigger_stats(r, num, at, sights, shots):
    """How player `num` aims when he fires and between shots: the flat angle (and its distance across at the foe)
    between each shot and the nearest-to-the-line foe the server says he sees (`fire_err_*`); the flat angle between
    his view and the nearest-to-it seen foe at each sample 150..1000 ms after a shot of his and not within 150 ms
    before his next (`hold_err_deg`); the shots a burst and the gaps inside a burst (shots TRIGGER_BURST_MS apart)."""
    out = {"fire_err_deg": [], "fire_err_u": [], "hold_err_deg": [], "burst_len": [], "shot_gap_ms": [],
           "in_sight_ms": 0, "stretches": 0, "stretch_fired": 0, "swaps": 0}
    shot_ev = [(t, e) for k, t, e in r.events if k == "shot" and e["num"] == num]
    for t, e in shot_ev:
        now = at(t)
        me = now.get(num)
        if not me or not finite(me["pos"]) or not finite(e["dir"]):
            continue
        best = None
        for v in sights.seen_by(num, t):
            p = now.get(v)
            if not p or not p["alive"] or not finite(p["pos"]):
                continue
            to = tuple(p["pos"][i] - me["pos"][i] for i in range(3))
            a = flat_angle(e["dir"], to)
            if a is not None and (best is None or a < best[0]):
                best = (a, math.hypot(to[0], to[2]))
        if best:
            out["fire_err_deg"].append(math.degrees(best[0]))
            out["fire_err_u"].append(best[0] * best[1])
    st = sorted(shots)
    times = [t for t, _ in r.samples]
    for t, rows in r.samples:
        i = bisect.bisect_right(st, t) - 1
        if i < 0 or not TRIGGER_HOLD_MS[0] <= t - st[i] <= TRIGGER_HOLD_MS[1]:
            continue
        if i + 1 < len(st) and st[i + 1] - t < TRIGGER_HOLD_MS[0]:
            continue
        me = next((p for p in rows if p["num"] == num), None)
        if not me or not me["alive"] or not finite(me["pos"]):
            continue
        seen = sights.seen_by(num, t)
        best = None
        for p in rows:
            if p["num"] in seen and p["alive"] and finite(p["pos"]):
                to = (p["pos"][0] - me["pos"][0], p["pos"][2] - me["pos"][2])
                a = abs(_wrap_deg(math.degrees(math.atan2(to[0], to[1]) - me["yaw"])))
                best = a if best is None else min(best, a)
        if best is not None:
            out["hold_err_deg"].append(best)
    del times
    # the crosshair on a seen foe (AIM_ON_*): stretches on one foe, the share with a shot, swaps to another foe
    # without a shot (AIM_SWAP_MS)
    stretch = []
    prev_t = None
    for t, rows in r.samples:
        dt = 0 if prev_t is None else min(t - prev_t, 100)
        prev_t = t
        me = next((p for p in rows if p["num"] == num), None)
        if not me or not me["alive"] or not finite(me["pos"]):
            continue
        seen = sights.seen_by(num, t)
        on = []
        near = False
        for p in rows:
            if p["num"] in seen and p["alive"] and finite(p["pos"]):
                to = (p["pos"][0] - me["pos"][0], p["pos"][2] - me["pos"][2])
                if math.hypot(*to) >= AIM_ON_RANGE:
                    continue
                near = True
                a = abs(_wrap_deg(math.degrees(math.atan2(to[0], to[1]) - me["yaw"])))
                if a <= AIM_ON_DEG:
                    on.append((a, p["num"]))
        if not near:
            continue
        out["in_sight_ms"] += dt
        if not on:
            continue
        foe = min(on)[1]
        if stretch and stretch[-1][0] == foe and t - stretch[-1][2] <= 100:
            stretch[-1][2] = t
        else:
            stretch.append([foe, t, t])
    for i, (foe, a, b) in enumerate(stretch):
        j = bisect.bisect_left(st, a)
        fired = j < len(st) and st[j] <= b + 50
        out["stretches"] += 1
        out["stretch_fired"] += fired
        if not fired and i + 1 < len(stretch) and stretch[i + 1][0] != foe and stretch[i + 1][1] - b <= AIM_SWAP_MS:
            out["swaps"] += 1
    n = 1
    for a, b in zip(st, st[1:]):
        if b - a <= TRIGGER_BURST_MS:
            n += 1
            out["shot_gap_ms"].append(b - a)
        else:
            out["burst_len"].append(n)
            n = 1
    if st:
        out["burst_len"].append(n)
    return out


def movement_summary(m):
    """The movement measures of one player (see `movement_stats`)."""
    if not m or not m["alive_ms"]:
        return None
    mins = m["alive_ms"] / 60000.0
    per = lambda c, ms: round(c * 60000.0 / ms, 2) if ms else None  # noqa: E731
    share = lambda c, n: round(c / n, 3) if n else None  # noqa: E731
    return {"alive_min": round(mins, 2),
            "jumps_per_min": per(m["jumps_travel"] + m["jumps_fight"], m["alive_ms"]),
            "jumps_travel_per_min": per(m["jumps_travel"], m["travel_ms"]),
            "jumps_fight_per_min": per(m["jumps_fight"], m["fight_ms"]),
            "air": share(m["air"], m["samples"]), "crouch": share(m["crouch"], m["samples"]),
            "ladder": share(m["ladder"], m["samples"]),
            "speed": {"median": pct(m["speed"], 0.5), "p90": pct(m["speed"], 0.9)},
            "stops_per_min": per(len(m["stops"]), m["alive_ms"]), "stop_ms": pct(m["stops"], 0.5),
            "turn_deg_s": {"median": pct(m["turn"], 0.5), "p90": pct(m["turn"], 0.9)},
            "view_held": share(m["held"], m["turn_n"]),
            "shots_crouched": share(m["shots_crouch"], m["shots"]), "shots_in_air": share(m["shots_air"], m["shots"]),
            "path_straightness": pct(m["straight"], 0.5)}


def overlap(recs, rules):
    """Per map: where each group spends its alive time (OVERLAP_CELL cells, flat) and how much of the people's
    heat map each style's covers: the sum over cells of the smaller of the two shares (1 = the same places, 0 = none
    shared)."""
    heat = {}
    for r in recs:
        mp = str(r.header.get("map", "?"))
        for _, rows in r.samples:
            for p in rows:
                if not p["alive"] or not finite(p["pos"]):
                    continue
                who = r.players.get(p["num"], {"bot": p["bot"], "name": ""})
                g = PEOPLE if not who["bot"] else (style_of(who.get("name", ""), rules) or UNKNOWN_STYLE)
                cell = (int(p["pos"][0] // OVERLAP_CELL), int(p["pos"][2] // OVERLAP_CELL))
                h = heat.setdefault(mp, {}).setdefault(g, {})
                h[cell] = h.get(cell, 0) + 1
    out = {}
    for mp, groups in heat.items():
        ppl = groups.get(PEOPLE)
        if not ppl:
            continue
        tp = sum(ppl.values())
        for g, h in groups.items():
            if g == PEOPLE:
                continue
            tg = sum(h.values())
            out.setdefault(mp, {})[g] = round(sum(min(c / tp, h.get(k, 0) / tg) for k, c in ppl.items()), 3)
    return out


def pct(v, q):
    if not v:
        return None
    s = sorted(v)
    k = (len(s) - 1) * q
    lo, hi = math.floor(k), math.ceil(k)
    return s[lo] + (s[hi] - s[lo]) * (k - lo)


def dist(a, b):
    """The distance of two places; None when either is not finite (a hostile file)."""
    if not (finite(a) and finite(b)):
        return None
    return math.sqrt(sum((a[i] - b[i]) ** 2 for i in range(3)))


def flat_angle(a, b):
    """The flat (about the vertical) angle between two directions (x, y, z), radians; None for a zero one."""
    la, lb = math.hypot(a[0], a[2]), math.hypot(b[0], b[2])
    if la < 1e-9 or lb < 1e-9:
        return None
    d = (math.atan2(a[0], a[2]) - math.atan2(b[0], b[2]) + math.pi) % (2 * math.pi) - math.pi
    return abs(d)


def sightings(r):
    """(t, viewer, seen) of every pair that enters the server's sight set while the viewer saw no
    one in the set before it (a first contact)."""
    prev = set()
    out = []
    for k, t, e in r.events:
        if k != "sight":
            continue
        cur = set(e["pairs"])
        busy = {v for v, _ in prev}
        for v, s in sorted(cur - prev):
            if v not in busy:
                out.append((t, v, s))
                busy.add(v)
        prev = cur
    return out


# a first shot counts within this long of the first contact; a direction change counts as one after
# a hit taken within this long; the angular speed bands of the aim error (deg/s)
FIRST_SHOT_WINDOW_MS = 3000
HIT_TURN_MS = 300
ASPEED_BANDS = (10.0, 30.0)
# a steady direction change holds its new direction (within 60 degrees) for this many more samples
STEADY_SAMPLES = 2


# the windows of the newer measures (ms, units, degrees)
RELOAD_AFTER_KILL_MS = 2000   # a reload this soon after his kill counts as "after a kill"
FIGHT_GAP_MS = 3000           # a shot with no shot of his and no hit on or by him in this long before opens a fight
LOW_HP = 40                   # his health falling under this opens a "low health" episode
LOW_WINDOW_MS = 2000          # what he did within this long of it
HEARD_RANGE = 2500.0          # a foe's shot this near (units) is one he could hear
HEARD_WINDOW_MS = 1500        # his view must turn toward the sound within this long
HEARD_NEAR_DEG = 20.0         # "toward": within this flat angle of the line to the sound
HEARD_CONTROL_MS = (-6000, -4000, 4000, 6000)  # the control moments of a heard shot, before and after it
CONTACT_RANGE = 1200.0        # the near first contacts: within this many units (`--contact-range`)
WINDOW_MS = 60000             # `compare` measures the rates of each player by minute of the file


class Sights:
    """The server's sight sets over time (the SIGHT records: a pair is (viewer, seen enemy))."""

    def __init__(self, r):
        ev = [(t, set(e["pairs"])) for k, t, e in r.events if k == "sight"]
        self.t = [t for t, _ in ev]
        self.sets = [s for _, s in ev]
        self.available = bool(ev)

    def seen_by(self, viewer, t):
        i = bisect.bisect_right(self.t, t) - 1
        return {b for a, b in self.sets[i] if a == viewer} if i >= 0 else set()


def _share(k, n):
    return {"n": n, "count": k, "share": round(k / n, 3) if n else None}


def newer_stats(r, num, at, hits, sights):
    """The reload, health and heard-sound measures of one player (each says "recorded": false
    for a file without that record type)."""
    out = {}
    # his alive time: the time between a sample he is alive in and the next (at most 250 ms of a gap)
    alive_ms, last = 0, None
    for st, rows in r.samples:
        if last is not None:
            alive_ms += min(st - last, 250)
        p = next((x for x in rows if x["num"] == num), None)
        last = st if p and p["alive"] else None
    alive_min = alive_ms / 60000.0
    kills = sorted(t for k, t, e in r.events if k == "death" and e["killer"] == num and e["victim"] != num)
    # reloads
    if not r.has("reload"):
        out["reloads"] = {"recorded": False}
    else:
        rel = [(t, e) for k, t, e in r.events if k == "reload" and e["num"] == num]
        n = len(rel)
        d = {"recorded": True, "n": n, "per_min": round(n / alive_min, 2) if alive_min else None,
             "alive_min": round(alive_min, 2)}
        d["foe_in_sight"] = _share(sum(1 for t, _ in rel if sights.seen_by(num, t)), n) if sights.available else None
        d["after_kill"] = _share(sum(1 for t, _ in rel if any(0 <= t - kt <= RELOAD_AFTER_KILL_MS for kt in kills)), n)
        d["empty"] = _share(sum(1 for _, e in rel if e["empty"]), n)
        out["reloads"] = d
    # health at the first shot of a fight; what he did under LOW_HP
    if not r.has("health"):
        out["health"] = {"recorded": False}
    else:
        hp = [(t, e["hp"]) for k, t, e in r.events if k == "health" and e["num"] == num]
        hp_t = [t for t, _ in hp]
        my_shots = sorted(t for k, t, e in r.events if k == "shot" and e["num"] == num)
        act = sorted(my_shots + [t for t, e in hits if e["by"] == num or e["victim"] == num])
        first = []
        for st in my_shots:
            j = bisect.bisect_left(act, st)  # act[j] is this shot or a same-time event
            prev = act[j - 1] if j > 0 else None
            if prev is None or st - prev > FIGHT_GAP_MS:
                i = bisect.bisect_right(hp_t, st) - 1
                if i >= 0:
                    first.append(hp[i][1])
        d = {"recorded": True, "n": len(first), "median": pct(first, 0.5), "p10": pct(first, 0.1),
             "values": first}  # the raw list, for pooling players (`--json`)
        low = [hp[i][0] for i in range(1, len(hp)) if hp[i - 1][1] >= LOW_HP and 0 < hp[i][1] < LOW_HP]
        if hp and 0 < hp[0][1] < LOW_HP:
            low.insert(0, hp[0][0])
        kept = sum(1 for t in low if any(t < st <= t + LOW_WINDOW_MS for st in my_shots))
        d["under_40"] = {"n": len(low), "kept_shooting": _share(kept, len(low))}
        if sights.available:
            insight = [t for t in low if sights.seen_by(num, t)]
            broke = 0
            for t in insight:
                later = [x for x in sights.t if t < x <= t + LOW_WINDOW_MS]
                broke += any(not sights.seen_by(num, x) for x in later)
            d["under_40"]["broke_line_of_sight"] = _share(broke, len(insight))
        else:
            d["under_40"]["broke_line_of_sight"] = None
        out["health"] = d
    # a foe's shot he could not see: did his view turn toward it?
    if not r.has("sound") or not sights.available:
        out["heard_shots"] = {"recorded": False}
    else:
        out["heard_shots"] = heard_turns(r, num, at, sights)
    return out


def heard_turns(r, num, at, sights):
    """Of the foe shots he could hear but not see, the share after which his view turned toward the sound; and the
    control: the same place at moments with no foe shot near him (HEARD_CONTROL_MS before and after each counted shot,
    the shooter out of his sight set, he alive and more than HEARD_NEAR_DEG off it), and how often his view came that
    near it as well. A moving player's view sweeps past many bearings by itself: the difference is what the sound did."""
    view = r.view()
    times = [t for t, _ in r.samples]
    foe_shots = []  # (t, place) of every shot of a foe of his within HEARD_RANGE of him

    def err(p, place):
        v = view(p["yaw"]) if math.isfinite(p["yaw"]) else None
        to = (place[0] - p["pos"][0], 0.0, place[2] - p["pos"][2])
        a = flat_angle((v[0], 0.0, v[1]), to) if v and finite(p["pos"]) else None
        return None if a is None else math.degrees(a)

    def turned_toward(t, place):
        i0 = bisect.bisect_right(times, t)
        for ti, rows in r.samples[i0:]:
            if ti > t + HEARD_WINDOW_MS:
                break
            p = next((x for x in rows if x["num"] == num), None)
            if not p or not p["alive"]:
                return False
            ee = err(p, place)
            if ee is not None and ee <= HEARD_NEAR_DEG:
                return True
        return False

    def foe_of(me, other):
        return other is not None and (other["team"] != me["team"] or me["team"] == 0)

    heard = []  # (t, shooter, place)
    for k, t, e in r.events:
        if k != "sound" or e["what"] != "shot" or e["num"] == num or not finite(e["pos"]):
            continue
        now = at(t)
        me, shooter = now.get(num), now.get(e["num"])
        if not me or not shooter or not me["alive"] or not finite(me["pos"]) or not foe_of(me, shooter):
            continue
        d = dist(me["pos"], e["pos"])
        if d is None or d > HEARD_RANGE:
            continue
        foe_shots.append(t)
        if e["num"] in sights.seen_by(num, t):
            continue
        e0 = err(me, e["pos"])
        if e0 is None or e0 <= HEARD_NEAR_DEG:
            continue  # already facing it: nothing turned
        heard.append((t, e["num"], e["pos"]))
    n = turned = 0
    cn = cturned = 0
    for t, who, place in heard:
        n += 1
        turned += turned_toward(t, place)
        for off in HEARD_CONTROL_MS:
            c = t + off
            if c < 0 or c + HEARD_WINDOW_MS > times[-1]:
                continue  # its window is not all in the file
            j = bisect.bisect_left(foe_shots, c - HEARD_WINDOW_MS)
            if j < len(foe_shots) and foe_shots[j] <= c + HEARD_WINDOW_MS:
                continue  # a foe shot near this moment: no control
            me = at(c).get(num)
            if not me or not me["alive"] or who in sights.seen_by(num, c):
                continue
            e0 = err(me, place)
            if e0 is None or e0 <= HEARD_NEAR_DEG:
                continue
            cn += 1
            cturned += turned_toward(c, place)
    d = {"recorded": True, **_share(turned, n), "control": _share(cturned, cn)}
    s, cs = d["share"], d["control"]["share"]
    d["difference"] = round(s - cs, 3) if s is not None and cs is not None else None
    return d


def stats(recs, bands, bots=False, contact_range=CONTACT_RANGE):
    out = {}
    for ri, r in enumerate(recs):
        times = [t for t, _ in r.samples]

        def at(t):
            i = bisect.bisect_right(times, t) - 1
            return {p["num"]: p for p in r.samples[i][1]} if i >= 0 else {}

        hits = [(t, e) for k, t, e in r.events if k == "hit" and e["accepted"]]
        contacts = sightings(r)
        sights = Sights(r)
        nums = sorted(r.players) if bots else r.humans()
        for num in nums:
            key = f"{ri}:{num}"
            o = out.setdefault(key, {"file": r.path, "num": num, "name": r.players[num].get("name", ""),
                                     "bot": r.players[num]["bot"], "shots": 0,
                                     "accepted": 0,
                                     "bands": {}, "turns_ms": [], "ttk_ms": [], "one_hit_kills": 0, "engage": [],
                                     "turns_hit": 0, "first_shot_ms": [], "aim": {}, "steady_ms": [],
                                     "first_shot_near_ms": [], "near_contacts": 0})
            taken = sorted(t for t, e in hits if e["victim"] == num)
            my_shots = sorted(t for k, t, e in r.events if k == "shot" and e["num"] == num)
            # first contact to the first shot
            for ct, v, s in contacts:
                if v != num:
                    continue
                i = bisect.bisect_left(my_shots, ct)
                shot = my_shots[i] if i < len(my_shots) and my_shots[i] - ct <= FIRST_SHOT_WINDOW_MS else None
                if shot is not None:
                    o["first_shot_ms"].append(shot - ct)
                # the near variant: the foe within the contact range at the contact, and still in his sight set
                # at the shot (the line of sight as the recorder knows it)
                now = at(ct)
                d = dist(now[v]["pos"], now[s]["pos"]) if v in now and s in now else None
                if d is None or d > contact_range:
                    continue
                o["near_contacts"] += 1
                if shot is not None and s in sights.seen_by(v, shot):
                    o["first_shot_near_ms"].append(shot - ct)
            mine = [(t, e) for t, e in hits if e["by"] == num]
            fights = sorted([t for k, t, e in r.events if k == "shot" and e["num"] == num] +
                            [t for t, e in hits if e["by"] == num or e["victim"] == num])
            # by range band: the shots, the shots near a hit (the old windowed count) and the accepted hits
            shot_band = []  # (t, band) of his shots, in time order
            for k, t, e in r.events:
                if k != "shot" or e["num"] != num:
                    continue
                o["shots"] += 1
                now = at(t)
                me = now.get(num)
                src = me["pos"] if me else e["origin"]
                foes = [p for n, p in now.items() if n != num and p["alive"]
                        and (me is None or p["team"] != me["team"] or p["team"] == 0)]
                rng = min((d for d in (dist(src, p["pos"]) for p in foes) if d is not None), default=None)
                near_hit = any(t - 250 <= ht <= t + 50 for ht, _ in mine)
                # the flat aim error at the shot against the nearest foe's angular speed
                near = min(((d, p) for p in foes for d in [dist(src, p["pos"])] if d is not None and d > 1.0),
                           key=lambda x: x[0], default=None)
                if near and finite(e["dir"]) and finite(src) and finite(near[1]["vel"]):
                    d, p = near
                    to = tuple(p["pos"][i] - src[i] for i in range(3))
                    err = flat_angle(e["dir"], to)
                    fl = math.hypot(to[0], to[2])
                    if err is not None and fl > 1.0:
                        vx, _, vz = p["vel"]
                        cross = abs(vx * to[2] - vz * to[0]) / fl
                        aspeed = math.degrees(cross / fl)
                        ab = next((f"<{b:g}" for b in ASPEED_BANDS if aspeed < b), f">={ASPEED_BANDS[-1]:g}")
                        o["aim"].setdefault(ab, []).append(math.degrees(err))
                band = "none" if rng is None else next((f"<{b}" for b in bands if rng < b), f">={bands[-1]}")
                s = o["bands"].setdefault(band, [0, 0, 0])
                s[0] += 1
                s[1] += int(near_hit)
                shot_band.append((t, band))
            # every accepted hit claim of his counts once, in the band of his last shot at or
            # before it (the server records a claim in the tick of its shot); a claim with no shot before it
            # (a throw, a blade) counts in "none"
            shot_ts = [t for t, _ in shot_band]
            for ht, _ in mine:
                i = bisect.bisect_right(shot_ts, ht) - 1
                band = shot_band[i][1] if i >= 0 else "none"
                o["bands"].setdefault(band, [0, 0, 0])[2] += 1
                o["accepted"] += 1
            # direction changes while fighting
            last_dir, last_t = None, None
            seq = []  # (t, walking direction or None when slow) of the alive samples, a None row at a death
            for t, rows in r.samples:
                p = next((x for x in rows if x["num"] == num), None)
                if not p or not p["alive"]:
                    seq.append(None)
                elif finite(p["vel"]) and math.hypot(p["vel"][0], p["vel"][2]) >= 50.0:
                    seq.append((t, math.atan2(p["vel"][2], p["vel"][0])))
            steady_dir, steady_t = None, None
            for i, s in enumerate(seq):
                # a steady change: the new direction holds for the next STEADY_SAMPLES samples
                if s is None:
                    steady_dir, steady_t = None, None
                    continue
                t, d = s
                if steady_dir is None:
                    steady_dir, steady_t = d, t
                    continue
                if abs((d - steady_dir + math.pi) % (2 * math.pi) - math.pi) > math.radians(60):
                    nxt = seq[i + 1:i + 1 + STEADY_SAMPLES]
                    if len(nxt) == STEADY_SAMPLES and all(
                            x is not None and abs((x[1] - d + math.pi) % (2 * math.pi) - math.pi) < math.radians(60)
                            for x in nxt):
                        j = bisect.bisect_left(fights, t - 1500)
                        if j < len(fights) and fights[j] <= t + 1500:
                            o["steady_ms"].append(t - steady_t)
                        steady_dir, steady_t = d, t
            for t, rows in r.samples:
                p = next((x for x in rows if x["num"] == num), None)
                if not p or not p["alive"]:
                    last_dir, last_t = None, None
                    continue
                if not finite(p["vel"]):
                    continue
                vx, _, vz = p["vel"]
                if math.hypot(vx, vz) < 50.0:
                    continue
                d = math.atan2(vz, vx)
                i = bisect.bisect_left(fights, t - 1500)
                fighting = i < len(fights) and fights[i] <= t + 1500
                if last_dir is None:
                    last_dir, last_t = d, t
                    continue
                turn = abs((d - last_dir + math.pi) % (2 * math.pi) - math.pi)
                if turn > math.radians(60):
                    if fighting and last_t is not None:
                        o["turns_ms"].append(t - last_t)
                        # a change within HIT_TURN_MS after a hit taken
                        j = bisect.bisect_right(taken, t) - 1
                        if j >= 0 and t - taken[j] <= HIT_TURN_MS:
                            o["turns_hit"] += 1
                    last_dir, last_t = d, t
            # first hit to kill and engagement distance: a kill on one hit of his has no time (it would read 0 ms)
            spawn_t = {}
            for k, t, e in r.events:
                if k == "spawn":
                    spawn_t[e["num"]] = t
                if k == "death" and e["killer"] == num and e["victim"] != num:
                    since = spawn_t.get(e["victim"], 0)
                    first = [ht for ht, he in mine if he["victim"] == e["victim"] and since <= ht <= t]
                    if len(first) >= 2:
                        o["ttk_ms"].append(t - min(first))
                    elif first:
                        o["one_hit_kills"] += 1
            for ht, he in mine:
                now = at(ht)
                if num in now and he["victim"] in now:
                    d = dist(now[num]["pos"], now[he["victim"]]["pos"])
                    if d is not None:
                        o["engage"].append(d)
            o["newer"] = newer_stats(r, num, at, hits, sights)
            o["move"] = movement_stats(r, num, my_shots, hits)
            o["trigger"] = trigger_stats(r, num, at, sights, my_shots)
            # the times of his shots, accepted hits, kills, deaths and reloads and his alive time by minute of the
            # file (for `compare`, which measures the rates by minute)
            alive = {}
            last = None
            for st, rows in r.samples:
                if last is not None:
                    alive[last // WINDOW_MS] = alive.get(last // WINDOW_MS, 0) + min(st - last, 250)
                p = next((x for x in rows if x["num"] == num), None)
                last = st if p and p["alive"] else None
            o["times"] = {
                "shots": my_shots, "hits": sorted(t for t, _ in mine),
                "kills": sorted(t for k, t, e in r.events if k == "death" and e["killer"] == num and e["victim"] != num),
                "deaths": sorted(t for k, t, e in r.events if k == "death" and e["victim"] == num),
                "reloads": sorted(t for k, t, e in r.events if k == "reload" and e["num"] == num),
                "alive_ms_by_min": alive,
            }
    res = []
    for o in out.values():
        nt = len(o["turns_ms"])
        res.append({
            "file": o["file"], "num": o["num"], "name": o["name"], "bot": o["bot"], "shots": o["shots"],
            # the accuracy: his accepted hit claims per shot, overall and by range band
            "accepted_hits": o["accepted"],
            "accepted_per_shot": round(o["accepted"] / o["shots"], 3) if o["shots"] else None,
            "accepted_per_shot_by_band": {b: {"shots": s, "accepted": a, "per_shot": round(a / s, 3) if s else None}
                                          for b, (s, _, a) in sorted(o["bands"].items())},
            # the old windowed number (a shot with any accepted hit of his 250 ms before to 50 ms after it): a burst
            # marks two or three shots per hit, so it is NOT an accuracy
            "near_hit_share_by_band": {b: {"shots": s, "near_hit": h, "share": round(h / s, 3) if s else None}
                                       for b, (s, h, _) in sorted(o["bands"].items())},
            "turn_ms": {"n": nt, "median": pct(o["turns_ms"], 0.5),
                        "p10": pct(o["turns_ms"], 0.1), "p90": pct(o["turns_ms"], 0.9)},
            "turns_after_hit": {"n": o["turns_hit"], "share": round(o["turns_hit"] / nt, 3) if nt else None},
            "steady_turn_ms": {"n": len(o["steady_ms"]), "median": pct(o["steady_ms"], 0.5),
                               "p10": pct(o["steady_ms"], 0.1), "p90": pct(o["steady_ms"], 0.9)},
            "first_shot_ms": {"n": len(o["first_shot_ms"]), "median": pct(o["first_shot_ms"], 0.5),
                              "p10": pct(o["first_shot_ms"], 0.1), "p90": pct(o["first_shot_ms"], 0.9)},
            # first contacts within the contact range only, the foe still in his sight set at the shot
            "first_shot_near_ms": {"range": contact_range, "contacts": o["near_contacts"],
                                   "n": len(o["first_shot_near_ms"]), "median": pct(o["first_shot_near_ms"], 0.5),
                                   "p10": pct(o["first_shot_near_ms"], 0.1), "p90": pct(o["first_shot_near_ms"], 0.9)},
            "aim_error_deg": {b: {"n": len(v), "median": round(pct(v, 0.5), 2)} for b, v in sorted(o["aim"].items())},
            # kills of two or more of his hits only; the kills on one hit of his are counted apart
            "first_hit_to_kill_ms": {"n": len(o["ttk_ms"]), "median": pct(o["ttk_ms"], 0.5),
                                     "one_hit_kills": o["one_hit_kills"]},
            "engagement": {"n": len(o["engage"]), "median": pct(o["engage"], 0.5)},
            # reloads, health, heard shots
            "reloads": o["newer"]["reloads"], "health": o["newer"]["health"], "heard_shots": o["newer"]["heard_shots"],
            # the raw lists, for pooling several players (`--json` only)
            "raw": {"turns_ms": o["turns_ms"], "steady_ms": o["steady_ms"], "first_shot_ms": o["first_shot_ms"],
                    "first_shot_near_ms": o["first_shot_near_ms"], "aim": o["aim"],
                    "bands": o["bands"], "turns_hit": o["turns_hit"], "ttk_ms": o["ttk_ms"], "engage": o["engage"],
                    "times": o["times"], "move": o.get("move"), "trigger": o.get("trigger")},
            "movement": movement_summary(o.get("move")),
        })
    return res


def _pc(d):
    return "no data" if not d or d["share"] is None else f"{d['share']:.0%} ({d['count']} of {d['n']})"


def newer_text(o):
    """The lines of one player's newer measures."""
    out = []
    r = o["reloads"]
    if not r["recorded"]:
        out.append("  reloads: not recorded")
    else:
        out.append(f"  reloads: {r['n']} ({r['per_min']} a minute over {r['alive_min']} alive min); with a foe in sight "
                   f"{_pc(r['foe_in_sight'])}; within {RELOAD_AFTER_KILL_MS // 1000} s after his kill {_pc(r['after_kill'])}; "
                   f"with an empty magazine {_pc(r['empty'])}")
    h = o["health"]
    if not h["recorded"]:
        out.append("  health: not recorded")
    else:
        u = h["under_40"]
        out.append(f"  health at the first shot of a fight: n {h['n']}, median {h['median']}, p10 {h['p10']}; under "
                   f"{LOW_HP}: {u['n']} times, kept shooting {_pc(u['kept_shooting'])}, broke line of sight "
                   f"{_pc(u['broke_line_of_sight'])}")
    s = o["heard_shots"]
    if not s["recorded"]:
        out.append("  heard shots: not recorded")
    else:
        diff = s.get("difference")
        out.append(f"  foe shots within {HEARD_RANGE:g} units he could not see, view turned toward the sound within "
                   f"{HEARD_WINDOW_MS / 1000:g} s: {_pc(s)}; control (the same place, no shot): "
                   f"{_pc(s.get('control'))}; difference "
                   + ("no data" if diff is None else f"{100 * diff:+.0f} points"))
    return out


PEOPLE = "PEOPLE"
UNKNOWN_STYLE = "bots"  # the group of bots whose style no rule gives
MIN_WINDOW_SHOTS = 5         # a minute counts for the hits per shot with at least this many shots of his
MIN_WINDOW_ALIVE_MS = 30000  # and for the rates a minute with at least this long alive in it


def style_rules(texts):
    """The style rules of `--style-map` / `--style-file` texts: `name=style` (an in-game name) or `prefix*=style` (the
    names `prefix` + digits, a lobby bot group's bots), separated by commas or new lines; `#` starts a comment.
    Returns (names, prefixes), names compared without case."""
    names, prefixes = {}, []
    for text in texts:
        for item in text.replace("\r", "\n").replace(",", "\n").split("\n"):
            item = item.split("#", 1)[0].strip()
            if not item:
                continue
            key, eq, style = item.partition("=")
            key, style = key.strip(), style.strip().lower()
            if not eq or not key or not style or not style.replace("_", "").isalnum() or style.upper() == PEOPLE:
                raise RecordingError(f"a style rule is name=style or prefix*=style: {clean(item)}")
            if key.endswith("*"):
                prefixes.append((key[:-1].lower(), style))
            else:
                names[key.lower()] = style
    prefixes.sort(key=lambda p: -len(p[0]))  # the longest prefix wins
    return names, prefixes


def style_of(name, rules):
    names, prefixes = rules
    low = name.lower()
    if low in names:
        return names[low]
    for pre, style in prefixes:
        if low.startswith(pre) and low[len(pre):].isdigit():
            return style
    return None


def _spread(v):
    return {"n": len(v), "median": pct(v, 0.5), "q1": pct(v, 0.25), "q3": pct(v, 0.75), "p90": pct(v, 0.9)}


def _minutes(o):
    """His (alive minutes, shots, hits, kills, deaths, reloads) of each minute of the file he was alive in."""
    tm = o["raw"]["times"]
    out = []
    for w, ms in sorted(tm["alive_ms_by_min"].items()):
        count = lambda ts, w=w: sum(1 for t in ts if t // WINDOW_MS == w)  # noqa: E731
        out.append((ms, count(tm["shots"]), count(tm["hits"]), count(tm["kills"]), count(tm["deaths"]),
                    count(tm["reloads"])))
    return out


# (key, label, kind, format): kind "rate" is one value a player-minute, "events" pools his events, "share" pools counts
COMPARE_MEASURES = (
    ("hits_per_shot", "hits per shot", "rate", "{:.2f}"),
    ("kills_per_min", "kills a minute", "rate", "{:.2f}"),
    ("deaths_per_min", "deaths a minute", "rate", "{:.2f}"),
    ("first_shot_near_ms", "first shot ms (near contact)", "events", "{:.0f}"),
    ("aim_error_deg", "aim error deg", "events", "{:.1f}"),
    ("strafe_hold_ms", "strafe held ms", "events", "{:.0f}"),
    ("turns_after_hit", "turns 300 ms after a hit %", "share", None),
    ("ttk_ms", "first hit to kill ms", "events", "{:.0f}"),
    ("engage", "engage distance", "events", "{:.0f}"),
    ("reloads_per_min", "reloads a minute", "rate", "{:.2f}"),
    ("reload_empty", "reloads on empty %", "share", None),
    ("reload_foe_in_sight", "reloads, foe in sight %", "share", None),
    ("heard_turned", "heard, turned %", "share", None),
    ("heard_control", "  same place, no shot %", "share", None),
    ("heard_diff", "  turned minus no shot", "diff", None),
    # movement (movement_stats): "per_min" pools a count over a time, "share" pools counts
    ("jumps_per_min", "jumps a minute", "per_min", "{:.1f}"),
    ("jumps_travel_per_min", "  travelling", "per_min", "{:.1f}"),
    ("jumps_fight_per_min", "  in a fight", "per_min", "{:.1f}"),
    ("air", "time in the air %", "share", None),
    ("crouch", "time crouched %", "share", None),
    ("ladder", "time on ladders %", "share", None),
    ("speed", "speed moving u/s", "events", "{:.0f}"),
    ("stops_per_min", "stops a minute", "per_min", "{:.1f}"),
    ("stop_ms", "stop length ms", "events", "{:.0f}"),
    ("turn", "view turn deg/s travelling", "events", "{:.1f}"),
    ("view_held", "view held still %", "share", None),
    ("shots_crouched", "shots fired crouched %", "share", None),
    ("shots_in_air", "shots fired in the air %", "share", None),
    ("straight", "path length / way made", "events", "{:.2f}"),
    ("pressed", "time pressed at a wall %", "share", None),
    ("knife_travel", "knife out travelling %", "share", None),
    # the trigger (trigger_stats): accurate when he fires, loose between shots
    ("fire_err_deg", "aim at the shot deg (seen foe)", "events", "{:.1f}"),
    ("fire_err_u", "  the same in units", "events", "{:.0f}"),
    ("hold_err_deg", "view off the foe between shots", "events", "{:.1f}"),
    ("burst_len", "shots a burst", "events", "{:.0f}"),
    ("shot_gap_ms", "shot gap in a burst ms", "events", "{:.0f}"),
    ("aim_fired", "crosshair on a foe, fired %", "share", None),
    ("aim_swaps_per_min", "  swapped foes, no shot /min", "per_min", "{:.1f}"),
    ("head_share", "his hits on the head %", "share", None),
)
# the measures shown with their 90th percentile too
P90_MEASURES = ("speed", "turn")


def compare(recs, rules, contact_range=CONTACT_RANGE):
    """The measures of the people against each style group of bots (see `main`)."""
    groups = {}  # group -> {"players": [names], "vals": {key: list}, "counts": {key: [count, n]}}
    for o in stats(recs, [500.0, 1500.0, 3000.0], bots=True, contact_range=contact_range):
        g = PEOPLE if not o["bot"] else (style_of(o["name"], rules) or UNKNOWN_STYLE)
        d = groups.setdefault(g, {"players": [], "vals": {}, "counts": {}})
        d["players"].append(o["name"] or "?")
        vals = d["vals"]
        add = lambda k, v: vals.setdefault(k, []).extend(v)  # noqa: E731
        cnt = d["counts"]

        def tally(k, c, n):
            s = cnt.setdefault(k, [0, 0])
            s[0] += c
            s[1] += n

        has_reloads = o["reloads"].get("recorded")
        for ms, shots, hits, kills, deaths, reloads in _minutes(o):
            if shots >= MIN_WINDOW_SHOTS:
                add("hits_per_shot", [hits / shots])
            if ms >= MIN_WINDOW_ALIVE_MS:
                add("kills_per_min", [kills * 60000.0 / ms])
                add("deaths_per_min", [deaths * 60000.0 / ms])
                if has_reloads:
                    add("reloads_per_min", [reloads * 60000.0 / ms])
        add("first_shot_near_ms", o["raw"]["first_shot_near_ms"])
        for v in o["raw"]["aim"].values():
            add("aim_error_deg", v)
        add("strafe_hold_ms", o["raw"]["steady_ms"])
        add("ttk_ms", o["raw"]["ttk_ms"])
        add("engage", o["raw"]["engage"])
        tally("turns_after_hit", o["turns_after_hit"]["n"], o["turn_ms"]["n"])
        if has_reloads:
            r = o["reloads"]
            tally("reload_empty", r["empty"]["count"], r["n"])
            if r.get("foe_in_sight"):
                tally("reload_foe_in_sight", r["foe_in_sight"]["count"], r["n"])
        h = o["heard_shots"]
        if h.get("recorded"):
            tally("heard_turned", h["count"], h["n"])
            tally("heard_control", h["control"]["count"], h["control"]["n"])
        tr = o["raw"].get("trigger")
        if tr:
            for k in ("fire_err_deg", "fire_err_u", "hold_err_deg", "burst_len", "shot_gap_ms"):
                add(k, tr[k])
            if "stretches" in tr:
                tally("aim_fired", tr["stretch_fired"], tr["stretches"])
                tally("aim_swaps_per_min", tr["swaps"], tr["in_sight_ms"])
        mv = o["raw"].get("move")
        if mv:
            tally("jumps_per_min", mv["jumps_travel"] + mv["jumps_fight"], mv["alive_ms"])
            tally("jumps_travel_per_min", mv["jumps_travel"], mv["travel_ms"])
            tally("jumps_fight_per_min", mv["jumps_fight"], mv["fight_ms"])
            tally("stops_per_min", len(mv["stops"]), mv["alive_ms"])
            for k in ("air", "crouch", "ladder"):
                tally(k, mv[k], mv["samples"])
            tally("view_held", mv["held"], mv["turn_n"])
            tally("shots_crouched", mv["shots_crouch"], mv["shots"])
            tally("shots_in_air", mv["shots_air"], mv["shots"])
            add("speed", mv["speed"])
            add("stop_ms", mv["stops"])
            add("turn", mv["turn"])
            add("straight", mv["straight"])
            if "pressed_ms" in mv:
                tally("pressed", mv["pressed_ms"], mv["alive_ms"])
                tally("knife_travel", mv["knife_travel"], mv["travel_n"])
                tally("head_share", mv["heads_by"], mv["hits_by"])
    order = ([PEOPLE] if PEOPLE in groups else []) + sorted(g for g in groups if g not in (PEOPLE, UNKNOWN_STYLE)) + \
        ([UNKNOWN_STYLE] if UNKNOWN_STYLE in groups else [])
    measures = []
    for key, label, kind, _ in COMPARE_MEASURES:
        m = {"measure": key, "label": label.strip(), "kind": kind, "groups": {}, "distance": {}}
        for g in order:
            if kind == "diff":
                a, b = (measures[-2]["groups"][g]["share"], measures[-1]["groups"][g]["share"])
                m["groups"][g] = {"points": None if a is None or b is None else round(100 * (a - b), 1)}
            elif kind == "share":
                c, n = groups[g]["counts"].get(key, [0, 0])
                m["groups"][g] = _share(c, n)
            elif kind == "per_min":
                c, ms = groups[g]["counts"].get(key, [0, 0])
                m["groups"][g] = {"n": c, "minutes": round(ms / 60000.0, 1),
                                  "per_min": round(c * 60000.0 / ms, 2) if ms else None}
            else:
                m["groups"][g] = _spread(groups[g]["vals"].get(key, []))
        p = m["groups"].get(PEOPLE)
        for g in order:
            if g == PEOPLE or p is None:
                continue
            if kind == "diff":
                a, b = m["groups"][g]["points"], p["points"]
                m["distance"][g] = None if a is None or b is None else round(a - b, 1)
            elif kind == "per_min":
                a, b = m["groups"][g]["per_min"], p["per_min"]
                # a rate pooled over the time: the distance is the ratio to the people's
                m["distance"][g] = round(a / b, 2) if a is not None and b else None
            elif kind == "share":
                a, b = m["groups"][g]["share"], p["share"]
                # a share has no spread of its own: the distance is in points
                m["distance"][g] = None if a is None or b is None else round(100 * (a - b), 1)
            else:
                width = (p["q3"] - p["q1"]) if p["n"] >= 4 else None
                gm = m["groups"][g]["median"]
                m["distance"][g] = (round((gm - p["median"]) / width, 2)
                                    if width and gm is not None else None)
        measures.append(m)
    return {"files": [r.path for r in recs],
            "minutes": round(sum(r.duration_ms() for r in recs) / 60000.0, 1),
            "contact_range": contact_range,
            "groups": {g: {"players": len(groups[g]["players"]), "names": sorted(set(groups[g]["players"]))}
                       for g in order},
            "measures": measures,
            "overlap": overlap(recs, rules),
            "objectives": objective_compare(recs, rules)}


# the people's targets the human-style bots are fitted to (`fit`): (const name, measure, what of it, unit)
FIT_TARGETS = (
    ("JUMPS_TRAVEL_PER_MIN", "jumps_travel_per_min", "per_min", "jumps a minute travelling"),
    ("JUMPS_FIGHT_PER_MIN", "jumps_fight_per_min", "per_min", "jumps a minute in a fight"),
    ("CROUCH_SHARE", "crouch", "share", "share of the time crouched"),
    ("SHOTS_CROUCHED", "shots_crouched", "share", "share of the shots fired crouched"),
    ("VIEW_HELD", "view_held", "share", "share of the travelling time the view is held still"),
    ("STOP_MS", "stop_ms", "median", "stop length (0.5 s or more), ms"),
    ("STOPS_PER_MIN", "stops_per_min", "per_min", "stops a minute"),
    ("SPEED", "speed", "median", "speed when moving, u/s"),
    ("SPEED_P90", "speed", "p90", "speed when moving, 90th percentile, u/s"),
    ("FIRST_SHOT_NEAR_MS", "first_shot_near_ms", "median", "first shot after a near contact, ms"),
    ("FIRST_SHOT_NEAR_Q1_MS", "first_shot_near_ms", "q1", "the same, lower quartile, ms"),
    ("HITS_PER_SHOT", "hits_per_shot", "median", "hits per shot (per minute)"),
    ("TTK_MS", "ttk_ms", "median", "first hit to kill, ms"),
    ("AIM_ERROR_DEG", "aim_error_deg", "median", "aim error, degrees"),
    ("FIRE_ERR_DEG", "fire_err_deg", "median", "aim at the shot against the seen foe nearest the line, degrees"),
    ("FIRE_ERR_U", "fire_err_u", "median", "the same across at the foe, units"),
    ("HOLD_ERR_DEG", "hold_err_deg", "median", "view off the nearest seen foe between shots, degrees"),
    ("SHOT_GAP_MS", "shot_gap_ms", "median", "shot gap inside a burst, ms"),
    ("KILLS_PER_MIN", "kills_per_min", "median", "kills a minute"),
    ("DEATHS_PER_MIN", "deaths_per_min", "median", "deaths a minute"),
)


def fit(c, group=PEOPLE):
    """The targets of `group` in a `compare` result: {const name: value or None}."""
    by = {m["measure"]: m["groups"].get(group) for m in c["measures"]}
    out = {}
    for name, key, what, _ in FIT_TARGETS:
        g = by.get(key)
        v = None if g is None else g.get(what)
        out[name] = None if v is None else round(float(v), 3)
    return out


def fit_rust(targets, players, fitted, minutes):
    """The generated Rust module of the targets (`dc-botclient/src/people.rs`)."""
    lines = ["//! The recorded people's measures the human-style bots are fitted to (level 50 = their median): GENERATED by",
             "//! `python -I tools/match_recording.py fit <recordings> --style-map <rules> --players <n> --fitted <date>",
             "//! --rust crates/dc-botclient/src/people.rs`; do not edit by hand, record more play and fit again.",
             "// Provenance: ORIGINAL (measured from recorded DeCombat play; no 2009 behaviour)",
             f"// DC-DEFAULT: BOT-240 (proposed) fitted {fitted}, n = {players} player(s), {minutes} minutes",
             "",
             f"/// The day of the fit.\npub const FITTED: &str = \"{fitted}\";",
             f"/// How many people the recordings hold.\npub const PLAYERS: u32 = {players};"]
    for name, _, _, label in FIT_TARGETS:
        v = targets.get(name)
        lines.append(f"/// {label[0].upper() + label[1:]}.")
        lines.append(f"pub const {name}: f32 = {0.0 if v is None else v!r};")
    return "\n".join(lines) + "\n"


def compare_text(c):
    order = list(c["groups"])
    head = ", ".join(f"{g} {d['players']}" + (f" ({', '.join(d['names'][:4])}{', ...' if len(d['names']) > 4 else ''})"
                                               if g == PEOPLE else "") for g, d in c["groups"].items())
    lines = [f"compare: {len(c['files'])} file(s), {c['minutes']} min; {head}",
             "median [middle half] n; d: the group's median minus the people's, in the people's middle half "
             "(a share: in points)"]
    if PEOPLE not in c["groups"]:
        lines.append("no person in these files: no distances")
    fmt = {k: f for k, _, _, f in COMPARE_MEASURES}
    label = {k: lab for k, lab, _, _ in COMPARE_MEASURES}
    cols = [f"{'measure':<29}"] + [f"{g:<26}" for g in order]
    lines.append(" ".join(cols).rstrip())
    empty = []
    for m in c["measures"]:
        if all(v.get("n", 1) == 0 or v.get("points", 0) is None for v in m["groups"].values()):
            empty.append(label[m["measure"]].strip())
            continue
        row = [f"{label[m['measure']]:<29}"]
        for g in order:
            v = m["groups"][g]
            d = m["distance"].get(g)
            if m["kind"] == "diff":
                cell = "-" if v["points"] is None else f"{v['points']:+.0f} points"
                if d is not None:
                    cell += f" d {d:+.0f}"
            elif m["kind"] == "per_min":
                cell = "-" if v["per_min"] is None else f"{fmt[m['measure']].format(v['per_min'])} ({v['n']} in {v['minutes']} min)"
                if d is not None:
                    cell += f" x{d:.2f}"
            elif m["kind"] == "share":
                cell = "-" if v["share"] is None else f"{100 * v['share']:.0f}% of {v['n']}"
                if d is not None:
                    cell += f" d {d:+.0f}"
            else:
                f = fmt[m["measure"]]
                cell = "-" if v["median"] is None else \
                    f"{f.format(v['median'])} [{f.format(v['q1'])}..{f.format(v['q3'])}] {v['n']}"
                if m["measure"] in P90_MEASURES and v["p90"] is not None:
                    cell += f" p90 {f.format(v['p90'])}"
                if d is not None:
                    cell += f" d {d:+.1f}"
            row.append(f"{cell:<26}")
        lines.append(" ".join(row).rstrip())
    for mp, row in sorted((c.get("overlap") or {}).items()):
        lines.append(f"where they go, {mp}: share of the people's heat map covered (cells of {OVERLAP_CELL:.0f} u): "
                     + ", ".join(f"{g} {v:.2f}" for g, v in sorted(row.items())))
    if empty:
        lines.extend(textwrap.wrap("no data: " + "; ".join(empty), 110, subsequent_indent="  "))
    lines.extend(objective_lines(c.get("objectives"), order))
    return "\n".join(lines)

# ---- objective acts (DSV-720): CTF flags, the bomb, Quarantine infections, Spy Hunt, round ends ----

def act_extra(b):
    """The DSV-720 fields after an OBJECTIVE record's word (`b` from its num on): other, team, place, why; {} for a
    record of the older layout (num, word only) or one cut short."""
    i = 2 + b[1]
    if len(b) < i + 16:
        return {}
    other, team, has = b[i], b[i + 1], b[i + 2]
    x, y, z = struct.unpack_from("<3f", b, i + 3)
    n = b[i + 15]
    if len(b) < i + 16 + n:
        return {}
    return {"other": other, "team": team, "at": (x, y, z) if has else None,
            "why": clean(b[i + 16:i + 16 + n].decode("ascii", "replace"))}


def objective_acts(r):
    """The file's objective acts in time order: (t, word, num or None, other or None, team, place, why)."""
    out = []
    for k, t, e in r.events:
        if k != "objective":
            continue
        num = None if e["num"] == NO_NUM else e["num"]
        other = e.get("other", NO_NUM)
        out.append((t, e["word"], num, None if other == NO_NUM else other, e.get("team", 0), e.get("at"),
                    e.get("why", "")))
    return out


def alive_ms(r):
    """Each player's time alive in the file's samples (a gap above a second counts a second)."""
    out = {}
    prev = None
    for t, rows in r.samples:
        if prev is not None:
            dt = min(t - prev[0], 1000)
            for p in prev[1]:
                if p["alive"]:
                    out[p["num"]] = out.get(p["num"], 0) + dt
        prev = (t, rows)
    return out


def objectives(r):
    """One file's acts by player: {num: {word: count}}, plus the infections each player made (`infected_others`),
    the flag carries that ended in a capture (`carries_captured`), and the round ends with their reasons."""
    by = {}
    rounds = []
    carrier = {}  # team of the flag -> its carrier
    for t, word, num, other, team, at, why in objective_acts(r):
        if word == "round_end":
            rounds.append({"t": t, "win": team, "why": why})
            continue
        if num is not None:
            d = by.setdefault(num, {})
            d[word] = d.get(word, 0) + 1
        if word == "infected" and other is not None:
            d = by.setdefault(other, {})
            d["infected_others"] = d.get("infected_others", 0) + 1
        if word == "flag_taken" and num is not None:
            carrier[team] = num
        elif word in ("flag_dropped", "flag_returned"):
            carrier.pop(team, None)
        elif word == "flag_captured":
            c = carrier.pop(team, None)
            if c is not None:
                d = by.setdefault(c, {})
                d["carries_captured"] = d.get("carries_captured", 0) + 1
    return {"players": by, "rounds": rounds}


def objectives_text(r):
    o = objectives(r)
    name = lambda n: (r.players.get(n, {}).get("name") or "?") if n is not None else "-"  # noqa: E731
    lines = [f"{clean(r.path)}: {sum(1 for _ in objective_acts(r))} objective acts"]
    for t, word, num, other, team, at, why in objective_acts(r):
        where = "" if at is None else f" at ({at[0]:.0f}, {at[1]:.0f}, {at[2]:.0f})"
        lines.append(f"  {t / 1000.0:8.1f} s {word:<14} {name(num):<16}"
                     + (f" by {name(other)}" if other is not None else "")
                     + (f" team {team}" if team else "") + where + (f" ({why})" if why else ""))
    for n, d in sorted(o["players"].items()):
        lines.append(f"  #{n} {name(n)}: " + ", ".join(f"{k} {v}" for k, v in sorted(d.items())))
    if o["rounds"]:
        lines.append("  round ends: " + ", ".join(f"{x['why'] or '?'} (win {x['win']})" for x in o["rounds"]))
    return "\n".join(lines)


# the compare block of the acts: (key, label, kind, act word or count): "per_min" per minute alive, "share" counts
OBJECTIVE_MEASURES = (
    ("flags_taken", "flags taken a minute", "per_min", "flag_taken"),
    ("carries_captured", "  carries captured %", "share", ("carries_captured", "flag_taken")),
    ("flags_returned", "flags returned a minute", "per_min", "flag_returned"),
    ("plants", "bombs planted a minute", "per_min", "plant"),
    ("defuses", "bombs defused a minute", "per_min", "defuse"),
    ("infected_others", "infections made a minute", "per_min", "infected_others"),
    ("survived", "Quarantine ends survived %", "share", ("survived", "human_round_ends")),
    ("intel", "intel seized a minute", "per_min", "intel_taken"),
)


def objective_compare(recs, rules):
    """The acts of the people against each style group of bots, as `compare` groups them (its own block)."""
    groups = {}
    for r in recs:
        o = objectives(r)
        alive = alive_ms(r)
        # the humans present at each Quarantine round end (a SURVIVED act's denominator)
        human_ends = {}
        if any(w == "infected" for _, w, *_ in objective_acts(r)):
            times = [t for t, _ in r.samples]
            for x in o["rounds"]:
                i = bisect.bisect_right(times, x["t"]) - 1
                for p in (r.samples[i][1] if i >= 0 else []):
                    if p["team"] == 1:
                        human_ends[p["num"]] = human_ends.get(p["num"], 0) + 1
            # a survivor counts even when the sample before the end missed him
            for n, d in o["players"].items():
                human_ends[n] = max(human_ends.get(n, 0), d.get("survived", 0))
        for num, p in r.players.items():
            g = PEOPLE if not p["bot"] else (style_of(p.get("name", ""), rules) or UNKNOWN_STYLE)
            d = groups.setdefault(g, {"ms": 0, "counts": {}})
            d["ms"] += alive.get(num, 0)
            mine = dict(o["players"].get(num, {}))
            mine["human_round_ends"] = human_ends.get(num, 0)
            for k, v in mine.items():
                d["counts"][k] = d["counts"].get(k, 0) + v
    rows = []
    for key, label, kind, what in OBJECTIVE_MEASURES:
        m = {"measure": key, "label": label.strip(), "kind": kind, "groups": {}}
        for g, d in groups.items():
            if kind == "per_min":
                c = d["counts"].get(what, 0)
                m["groups"][g] = {"n": c, "minutes": round(d["ms"] / 60000.0, 1),
                                  "per_min": round(c * 60000.0 / d["ms"], 2) if d["ms"] else None}
            else:
                m["groups"][g] = _share(d["counts"].get(what[0], 0), d["counts"].get(what[1], 0))
        rows.append(m)
    return rows


def objective_lines(rows, order):
    """The compare block of the acts; nothing when the files hold no act of a measure."""
    label = {k: lab for k, lab, _, _ in OBJECTIVE_MEASURES}
    lines = []
    for m in rows or []:
        g = m["groups"]
        if not any((v.get("n") or 0) > 0 for v in g.values()):
            continue
        row = [f"{label[m['measure']]:<29}"]
        for k in order:
            v = g.get(k)
            if v is None:
                cell = "-"
            elif m["kind"] == "per_min":
                cell = "-" if v["per_min"] is None else f"{v['per_min']:.2f} ({v['n']} in {v['minutes']} min)"
            else:
                cell = "-" if v["share"] is None else f"{100 * v['share']:.0f}% of {v['n']}"
            row.append(f"{cell:<26}")
        lines.append(" ".join(row).rstrip())
    return (["objective acts (DSV-720): a minute alive, or a share"] + lines) if lines else []


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    a = sub.add_parser("info")
    a.add_argument("file")
    a.add_argument("--json", action="store_true")
    h = sub.add_parser("heatmap")
    h.add_argument("files", nargs="+")
    h.add_argument("--map", required=True)
    h.add_argument("--out", required=True)
    h.add_argument("--cells", type=int, default=64, help=f"grid cells a side, 1..{MAX_CELLS}")
    s = sub.add_parser("stats")
    s.add_argument("files", nargs="+")
    s.add_argument("--bands", default="500,1500,3000",
                   help="the range bands' upper edges in world units (default 500,1500,3000)")
    s.add_argument("--json", action="store_true")
    s.add_argument("--bots", action="store_true", help="the bots as well (every player)")
    s.add_argument("--contact-range", type=float, default=CONTACT_RANGE,
                   help=f"the near first contacts: within this many units (default {CONTACT_RANGE:g})")
    c = sub.add_parser("compare")
    c.add_argument("files", nargs="+")
    c.add_argument("--style-map", action="append", default=[],
                   help="name=style or prefix*=style, comma separated (prefix*: the names prefix + digits)")
    c.add_argument("--style-file", action="append", default=[], help="a text file of the same rules, one a line")
    c.add_argument("--contact-range", type=float, default=CONTACT_RANGE,
                   help=f"the near first contacts: within this many units (default {CONTACT_RANGE:g})")
    c.add_argument("--json", action="store_true")
    ob = sub.add_parser("objectives",
                        help="the objective acts of each file (flags, bomb, infections, intel, round ends)")
    ob.add_argument("files", nargs="+")
    ob.add_argument("--json", action="store_true")
    f = sub.add_parser("fit", help="the people's targets of the human style (level 50 = their median)")
    f.add_argument("files", nargs="+")
    f.add_argument("--style-map", action="append", default=[])
    f.add_argument("--players", type=int, help="how many people (two accounts of one person are one)")
    f.add_argument("--fitted", default="", help="the day the play was recorded, YYYY-MM-DD")
    f.add_argument("--rust", help="write the targets as the bots' Rust module here")
    f.add_argument("--contact-range", type=float, default=CONTACT_RANGE)
    args = ap.parse_args(argv)
    try:
        return run(args)
    except (RecordingError, OSError) as e:
        print(f"match_recording: {clean(e)}", file=sys.stderr)
        return 2


def run(args):
    if args.cmd == "info":
        d = info(Recording(args.file))
        if args.json:
            print(json.dumps(d))
        else:
            hd = d["header"]
            g = lambda k: clean(hd.get(k))
            print(f"{clean(d['file'])}: format {d['version']}, map {g('map')}, mode {g('mode')}, "
                  f"tick {g('tick_hz')} Hz, samples {g('sample_hz')}/s, sight {g('sight')}")
            print(f"  {len(d['players'])} players: " + ", ".join(
                f"#{p['num']} {p.get('name') or '?'}{' (bot)' if p['bot'] else ''} team {p['team']}"
                for p in d["players"]))
            print(f"  {d['duration_s']} s, {d['samples']} samples ({d['sample_rate']}/s), events {d['events']}")
            print(newer_line(d))
            t = d["trailer"]
            print("  trailer: " + (f"{t['samples']} samples written, {t['dropped_samples']} samples and "
                                   f"{t['dropped_records']} records dropped"
                                   + ("; the file reached its cap" if t.get("capped") else "")
                                   if t else "none (the file was cut)"))
        return 0
    recs = [Recording(f) for f in args.files]
    if args.cmd == "heatmap":
        text, n = heatmap(recs, args.map, args.cells)
        with open(args.out, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
        print(f"heatmap of {n} recording(s) of {args.map}: {args.out}")
        return 0
    if args.cmd == "objectives":
        if args.json:
            print(json.dumps([{"file": r.path, "acts": objective_acts(r), **objectives(r)} for r in recs]))
        else:
            print("\n".join(objectives_text(r) for r in recs))
        return 0
    if not (math.isfinite(args.contact_range) and args.contact_range > 0):
        raise RecordingError("--contact-range: give a positive number of units")
    if args.cmd == "fit":
        c = compare(recs, style_rules(args.style_map), args.contact_range)
        if PEOPLE not in c["groups"]:
            raise RecordingError("fit: no person in these files")
        t = fit(c)
        players = args.players or c["groups"][PEOPLE]["players"]
        for name, _, _, label in FIT_TARGETS:
            print(f"{name:<24} {t[name]!s:<10} {label}")
        if args.rust:
            with open(args.rust, "w", encoding="utf-8", newline="\r\n") as out:
                out.write(fit_rust(t, players, args.fitted or "unknown", c["minutes"]))
            print(f"written: {args.rust}")
        return 0
    if args.cmd == "compare":
        texts = list(args.style_map)
        for path in args.style_file:
            with open(path, encoding="utf-8", errors="replace") as f:
                texts.append(f.read(1024 * 1024))
        c = compare(recs, style_rules(texts), args.contact_range)
        print(json.dumps(c) if args.json else compare_text(c))
        return 0
    try:
        bands = sorted(float(x) for x in args.bands.split(",") if x.strip())
    except ValueError:
        raise RecordingError(f"--bands: not numbers: {args.bands}")
    if not bands or not finite(bands):
        raise RecordingError("--bands: give one or more finite numbers")
    res = stats(recs, bands, bots=args.bots, contact_range=args.contact_range)
    if args.json:
        print(json.dumps(res))
    else:
        for o in res:
            print(f"#{o['num']} {o['name'] or '?'}{' (bot)' if o['bot'] else ''} ({o['file']}): {o['shots']} shots, "
                  f"{o['accepted_hits']} accepted hits ({o['accepted_per_shot']} per shot)")
            for b, v in o["accepted_per_shot_by_band"].items():
                w = o["near_hit_share_by_band"][b]
                print(f"  range {b}: {v['accepted']} accepted hits / {v['shots']} shots ({v['per_shot']} per shot); "
                      f"shots near a hit (windowed, not an accuracy) {w['near_hit']} ({w['share']})")
            print(f"  turns while fighting: {o['turn_ms']}; within {HIT_TURN_MS} ms of a hit taken: "
                  f"{o['turns_after_hit']}")
            print(f"  steady direction changes while fighting: {o['steady_turn_ms']}")
            print(f"  first contact to first shot: {o['first_shot_ms']}")
            print(f"  first contact within {o['first_shot_near_ms']['range']:g} units to first shot (foe still in "
                  f"sight): {o['first_shot_near_ms']}")
            print(f"  aim error (flat, deg) by the foe's angular speed (deg/s): {o['aim_error_deg']}")
            print(f"  first hit to kill (kills of 2+ of his hits): {o['first_hit_to_kill_ms']}; "
                  f"engagement distance: {o['engagement']}")
            for line in newer_text(o):
                print(line)
    return 0


if __name__ == "__main__":
    sys.exit(main())
