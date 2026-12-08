"""The A / B of the bots' play styles (BOT-203: `--style classic` against `--style human`) from rooms of the network
lab with the match recorder on (docs/BOTS.md, "Comparing the play styles"). Standard library only.

  python -I tools/style_ab.py <netlab out folder>... [--json]

Each folder is the `--out` of one `dc-netlab run` whose game servers recorded (`--dserver-args "-recorddir <abs>"`
with a folder inside it). Every `*.dcrec` under a folder is read with tools/match_recording.py; a bot's style and
level come from the `shooter` event of its own event log (`<nick>.events.jsonl` under the same folder), matched by its
in-game name. The bots are pooled by (style, level): their shots, accepted hits per shot, kills a minute (his kills
over the recording's minutes), deaths, the first contact to first shot median, the flat aim error median, and the
reloads with their shares (with a foe in sight, within 2 s after his kill, on an empty magazine) and of the foe shots
he could hear but not see, the share his view turned toward, next to the same share with no shot (the reader's
control), and the first shot median of the near first contacts (within 1200 units, the foe still in sight), and from the bots' run reports (`<nick>.report.json`) the acts
toward an enemy the bot had no knowledge of (BOT-228: shots, aims, hunt walks; "-" for a bot program without them).
"""

import argparse
import glob
import json
import os
import statistics
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import match_recording as mr  # noqa: E402


def bot_cells(folder):
    """In-game name -> (style, level) from the bots' event logs."""
    cells = {}
    for path in glob.glob(os.path.join(folder, "**", "*.events.jsonl"), recursive=True):
        nick = os.path.basename(path)[: -len(".events.jsonl")]
        try:
            with open(path, encoding="utf-8", errors="replace") as f:
                for line in f:
                    if '"shooter"' not in line:
                        continue
                    e = json.loads(line)
                    if e.get("ev") != "shooter":
                        continue
                    sk = e.get("skill") or {}
                    cells[nick] = (e.get("style") or "classic", sk.get("level"))
                    break
        except (OSError, ValueError):
            continue
    return cells


def blind_counts(folder):
    """In-game name -> (shots, aims, walks) toward an enemy the bot had no knowledge of (BOT-228), from the
    `shooter.blind` of its run report (`<nick>.report.json`); a report without it gives nothing."""
    out = {}
    for path in glob.glob(os.path.join(folder, "**", "*.report.json"), recursive=True):
        nick = os.path.basename(path)[: -len(".report.json")]
        try:
            with open(path, encoding="utf-8", errors="replace") as f:
                b = ((json.load(f) or {}).get("shooter") or {}).get("blind")
        except (OSError, ValueError, AttributeError):
            continue
        if isinstance(b, dict):
            out[nick] = tuple(int(b.get(k) or 0) for k in ("shots", "aims", "walks"))
    return out


def pool(folders):
    cells = {}
    for folder in folders:
        names = bot_cells(folder)
        blind = blind_counts(folder)
        files = sorted(glob.glob(os.path.join(folder, "**", "*.dcrec"), recursive=True))
        recs = [mr.Recording(f) for f in files]
        minutes = {r.path: r.duration_ms() / 60000.0 for r in recs}
        kills, deaths = {}, {}
        for r in recs:
            for k, _, e in r.events:
                if k != "death":
                    continue
                deaths[(r.path, e["victim"])] = deaths.get((r.path, e["victim"]), 0) + 1
                if e["killer"] != 0xFF and e["killer"] != e["victim"]:
                    kills[(r.path, e["killer"])] = kills.get((r.path, e["killer"]), 0) + 1
        for o in mr.stats(recs, [500.0, 1500.0, 3000.0], bots=True):
            cell = names.get(o["name"])
            if cell is None or cell[1] is None:
                continue
            d = cells.setdefault(cell, {"bots": 0, "shots": 0, "accepted": 0, "kills": 0, "deaths": 0, "minutes": 0.0,
                                        "first_shot_ms": [], "aim_deg": [], "reloads": 0, "reload_empty": 0,
                                        "reload_foe_in_sight": 0, "reload_after_kill": 0, "heard": 0, "heard_turned": 0,
                                        "heard_control": 0, "heard_control_turned": 0, "first_shot_near_ms": [],
                                        "blind": None})
            d["bots"] += 1
            b = blind.get(o["name"])
            if b is not None:
                d["blind"] = tuple(x + y for x, y in zip(d["blind"] or (0, 0, 0), b))
            d["shots"] += o["shots"]
            d["accepted"] += o["accepted_hits"]
            d["kills"] += kills.get((o["file"], o["num"]), 0)
            d["deaths"] += deaths.get((o["file"], o["num"]), 0)
            d["minutes"] += minutes[o["file"]]
            d["first_shot_ms"] += o["raw"]["first_shot_ms"]
            d["first_shot_near_ms"] += o["raw"]["first_shot_near_ms"]
            for v in o["raw"]["aim"].values():
                d["aim_deg"] += v
            rl = o["reloads"]
            if rl.get("recorded"):
                d["reloads"] += rl["n"]
                d["reload_empty"] += rl["empty"]["count"]
                d["reload_after_kill"] += rl["after_kill"]["count"]
                d["reload_foe_in_sight"] += (rl.get("foe_in_sight") or {}).get("count", 0)
            h = o["heard_shots"]
            if h.get("recorded"):
                d["heard"] += h["n"]
                d["heard_turned"] += h["count"]
                d["heard_control"] += h["control"]["n"]
                d["heard_control_turned"] += h["control"]["count"]
    return cells


def rows(cells):
    out = []
    share = lambda a, b: round(a / b, 3) if b else None  # noqa: E731
    for (style, level) in sorted(cells, key=lambda c: (c[1], c[0])):
        d = cells[(style, level)]
        out.append({
            "style": style, "level": level, "bots": d["bots"], "shots": d["shots"],
            "accepted_per_shot": share(d["accepted"], d["shots"]),
            "kills_per_min": round(d["kills"] / d["minutes"], 2) if d["minutes"] else None,
            "kills": d["kills"], "deaths": d["deaths"],
            "first_shot_ms": {"n": len(d["first_shot_ms"]),
                              "median": statistics.median(d["first_shot_ms"]) if d["first_shot_ms"] else None},
            "aim_error_deg": round(statistics.median(d["aim_deg"]), 2) if d["aim_deg"] else None,
            "reloads": d["reloads"], "reload_empty": share(d["reload_empty"], d["reloads"]),
            "reload_foe_in_sight": share(d["reload_foe_in_sight"], d["reloads"]),
            "reload_after_kill": share(d["reload_after_kill"], d["reloads"]),
            "heard": d["heard"], "heard_turned": share(d["heard_turned"], d["heard"]),
            "heard_control_turned": share(d["heard_control_turned"], d["heard_control"]),
            "blind": None if d["blind"] is None else dict(zip(("shots", "aims", "walks"), d["blind"])),
            "first_shot_near_ms": {"n": len(d["first_shot_near_ms"]),
                                   "median": statistics.median(d["first_shot_near_ms"]) if d["first_shot_near_ms"] else None},
        })
    return out


def text(rs):
    pc = lambda v: "-" if v is None else f"{100 * v:.1f}"  # noqa: E731
    lines = ["| style | level | bots | shots | hits/shot % | kills/min | deaths | first shot ms (n) | aim err deg | "
             "reloads | empty % | foe in sight % | after kill % | heard, turned % (n) | no shot, turned % | "
             "near first shot ms (n) | no knowledge: shots / aims / walks |",
             "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|"]
    for r in rs:
        fs = r["first_shot_ms"]
        lines.append(f"| {r['style']} | {r['level']} | {r['bots']} | {r['shots']} | {pc(r['accepted_per_shot'])} | "
                     f"{r['kills_per_min']} | {r['deaths']} | {fs['median']} ({fs['n']}) | {r['aim_error_deg']} | "
                     f"{r['reloads']} | {pc(r['reload_empty'])} | {pc(r['reload_foe_in_sight'])} | "
                     f"{pc(r['reload_after_kill'])} | {pc(r['heard_turned'])} ({r['heard']}) | "
                     f"{pc(r['heard_control_turned'])} | {r['first_shot_near_ms']['median']} ({r['first_shot_near_ms']['n']}) | "
                     + ("-" if r["blind"] is None else "{shots} / {aims} / {walks}".format(**r["blind"])) + " |")
    return "\n".join(lines)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("folders", nargs="+")
    ap.add_argument("--json", action="store_true")
    a = ap.parse_args(argv)
    try:
        rs = rows(pool(a.folders))
    except (mr.RecordingError, OSError) as e:
        print(f"style_ab: {mr.clean(e)}", file=sys.stderr)
        return 2
    print(json.dumps(rs) if a.json else text(rs))
    return 0


if __name__ == "__main__":
    sys.exit(main())
