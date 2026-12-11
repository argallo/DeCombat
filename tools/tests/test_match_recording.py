"""tools/match_recording.py on crafted files (DSV-671..674): a hostile or cut file ends as one clean line or is read up
to where it breaks, never a traceback; the statistics on made-up matches. Standard library only.

Run: python -I tools/tests/test_match_recording.py
"""

import contextlib
import io
import json
import math
import os
import struct
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, ".."))
import match_recording as mr  # noqa: E402

GOOD_HEADER = {"format": 1, "map": "Synth", "mode": "TDM", "mode_class": 1, "tick_hz": 30, "sample_hz": 20,
               "sight": True, "bounds": [-512.0, -64.0, -512.0, 512.0, 256.0, 512.0]}


def header(h=None, raw=None):
    text = raw if raw is not None else json.dumps(h if h is not None else GOOD_HEADER).encode()
    return mr.MAGIC + struct.pack("<HH", 1, len(text)) + text


def rec(kind, payload):
    return struct.pack("<BH", kind, len(payload)) + payload


def t(ms, body=b""):
    return struct.pack("<I", ms) + body


def block(num=7, flags=2, pos=(0.0, 0.0, 0.0), vel=(100.0, 0.0, 0.0)):
    return mr.BLOCK.pack(num, flags, 1, 0, 3, *pos, *vel, 0.0, 0.0)


def sample(ms, *blocks):
    return rec(mr.SAMPLE, t(ms, bytes([len(blocks)]) + b"".join(blocks)))


def player(num=7, bot=0, team=1, name=None):
    name = (f"P{num}" if name is None else name).encode()
    return rec(mr.PLAYER, t(0, bytes([num, bot, team, len(name)]) + name))


class Crafted(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="dc_match_recording_")

    def tearDown(self):
        for f in os.listdir(self.dir):
            os.remove(os.path.join(self.dir, f))
        os.rmdir(self.dir)

    def file(self, data, name="x.dcrec"):
        p = os.path.join(self.dir, name)
        with open(p, "wb") as f:
            f.write(data)
        return p

    def run_tool(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = mr.main(list(argv))
        return code, out.getvalue(), err.getvalue()

    def refused(self, data, *extra, cmd="info"):
        p = self.file(data)
        code, out, err = self.run_tool(cmd, p, *extra)
        self.assertEqual(code, 2, (out, err))
        self.assertEqual(len(err.strip().splitlines()), 1, err)
        self.assertNotIn("Traceback", err)
        return err

    def read(self, data):
        return mr.Recording(self.file(data))

    # the header
    def test_a_header_longer_than_the_file_is_refused(self):
        self.assertIn("header says", self.refused(mr.MAGIC + struct.pack("<HH", 1, 500) + b"{}"))

    def test_a_header_of_bad_utf8_or_no_json_is_refused(self):
        self.assertIn("not JSON", self.refused(header(raw=b"\xff\xfe{")))
        self.assertIn("not JSON", self.refused(header(raw=b"{not json")))

    def test_a_header_that_is_no_object_is_refused(self):
        self.assertIn("not a JSON object", self.refused(header(raw=b"[1, 2]")))

    def test_not_a_recording_and_a_missing_file(self):
        self.refused(b"PK\x03\x04 not ours")
        code, _, err = self.run_tool("info", os.path.join(self.dir, "missing.dcrec"))
        self.assertEqual(code, 2)
        self.assertEqual(len(err.strip().splitlines()), 1)

    def test_a_file_over_the_size_cap_is_refused(self):
        keep = mr.MAX_BYTES
        mr.MAX_BYTES = 64
        try:
            self.assertIn("more than", self.refused(header() + sample(0, block()) * 4))
        finally:
            mr.MAX_BYTES = keep

    # short records of each kind: read up to there
    def test_short_bodies_cut_the_reading_there(self):
        good = header() + player() + sample(0, block())
        for bad in [
            rec(mr.TRAILER, b"\x00" * 8),
            rec(mr.SAMPLE, t(50, bytes([3]) + block())),  # n above what the body holds
            rec(mr.SIGHT, t(50, struct.pack("<H", 5) + b"\x01\x02")),
            rec(mr.HIT, t(50, bytes([7, 8, 0, 1]) + struct.pack("<fH", 25.0, 3) + bytes([40]) + b"acc")),
            rec(mr.HIT, t(50, b"\x01")),
            rec(mr.SHOT, t(50, b"\x07\x03")),
            rec(mr.PLAYER, t(50, b"\x07")),
            rec(mr.PLAYER, t(50, bytes([7, 0, 1, 9]) + b"Ann")),  # a name longer than the body
            rec(mr.OBJECTIVE, t(50, bytes([7, 30]) + b"plant")),
            rec(mr.ROUND, b"\x01"),
        ]:
            r = self.read(good + bad + sample(100, block()))
            self.assertTrue(r.cut, bad)
            self.assertEqual(len(r.samples), 1, bad)
            p = self.file(good + bad)
            code, out, _ = self.run_tool("info", p, "--json")
            self.assertEqual(code, 0)
            self.assertTrue(json.loads(out)["cut"])

    def test_an_unknown_kind_is_skipped_whatever_its_length(self):
        r = self.read(header() + sample(0, block()) + rec(77, b"") + rec(78, b"\x01") + sample(50, block()))
        self.assertFalse(r.cut)
        self.assertEqual(len(r.samples), 2)

    def test_a_record_cut_in_its_length(self):
        r = self.read(header() + sample(0, block()) + b"\x03\x10")
        self.assertTrue(r.cut)
        self.assertEqual(len(r.samples), 1)

    # bounds, cells and non-finite numbers
    def test_bounds_that_are_not_six_finite_numbers_are_refused_by_the_heatmap(self):
        out = os.path.join(self.dir, "h.csv")
        for b in [None, [1, 2, 3], ["a"] * 6, [0, 0, 0, float("nan"), 1, 1], [0, 0, 0, float("inf"), 1, 1],
                  [5, 0, 5, 1, 1, 1], [True, 0, 0, 1, 1, 1]]:
            h = dict(GOOD_HEADER)
            if b is None:
                del h["bounds"]
            else:
                h["bounds"] = b
            err = self.refused(header(h) + player() + sample(0, block()), "--map", "Synth", "--out", out,
                               cmd="heatmap")
            self.assertIn("bounds", err)

    def test_cells_are_bounded(self):
        out = os.path.join(self.dir, "h.csv")
        for cells in ["0", str(mr.MAX_CELLS + 1)]:
            err = self.refused(header() + player() + sample(0, block()), "--map", "Synth", "--out", out,
                               "--cells", cells, cmd="heatmap")
            self.assertIn("--cells", err)

    def test_nan_and_inf_places_are_left_out(self):
        nan, inf = float("nan"), float("inf")
        data = header() + player()
        data += sample(0, block(pos=(nan, 0.0, 0.0)))
        data += sample(50, block(pos=(inf, 0.0, -inf), vel=(nan, 0.0, inf)))
        data += sample(100, block(pos=(10.0, 0.0, 10.0)))
        data += rec(mr.SHOT, t(120, bytes([7]) + struct.pack("<H3f3f", 3, 1, 0, 0, nan, 0, 0)))
        p = self.file(data)
        out = os.path.join(self.dir, "h.csv")
        code, _, err = self.run_tool("heatmap", p, "--map", "Synth", "--out", out, "--cells", "4")
        self.assertEqual(code, 0, err)
        with open(out, encoding="utf-8") as f:
            cells = sum(int(c) for line in f.read().splitlines()[1:] for c in line.split(",")[1:])
        self.assertEqual(cells, 1)
        code, _, err = self.run_tool("stats", p, "--json")
        self.assertEqual(code, 0, err)

    def test_control_characters_are_not_printed(self):
        h = dict(GOOD_HEADER, map="Syn\x1b[2Jth\x07", mode="T\rDM")
        code, out, _ = self.run_tool("info", self.file(header(h) + sample(0)))
        self.assertEqual(code, 0)
        self.assertNotIn("\x1b", out)
        self.assertNotIn("\x07", out)
        self.assertIn("map Syn[2Jth", out)

    def test_bad_bands_are_one_line(self):
        err = self.refused(header() + player() + sample(0, block()), "--bands", "near,far", cmd="stats")
        self.assertIn("--bands", err)

    # the fight statistics on made-up files
    @staticmethod
    def blk(num, team, pos, vel):
        return mr.BLOCK.pack(num, 2, team, 0, 3, *pos, *vel, 0.0, 0.0)

    @staticmethod
    def shot(ms, num, d, o=(0.0, 0.0, 0.0)):
        return rec(mr.SHOT, t(ms, bytes([num]) + struct.pack("<H3f3f", 3, *d, *o)))

    @staticmethod
    def hit(ms, by, victim):
        return rec(mr.HIT, t(ms, bytes([by, victim, 0, 1]) + struct.pack("<fH", 25.0, 3) + bytes([2]) + b"ok"))

    @staticmethod
    def sight(ms, *pairs):
        return rec(mr.SIGHT, t(ms, struct.pack("<H", len(pairs)) + b"".join(bytes(p) for p in pairs)))

    def stats_of(self, data, bots=False):
        res = mr.stats([self.read(data)], [500.0, 1500.0, 3000.0], bots=bots)
        return {o["num"]: o for o in res}

    def test_direction_changes_right_after_a_hit_taken_are_counted(self):
        data = header() + player(7) + player(8, bot=1, team=2)
        for ms in range(0, 3001, 50):
            vx = 100.0 if ms < 1000 or ms >= 2000 else -100.0
            data += sample(ms, self.blk(7, 1, (0.0, 0.0, 0.0), (vx, 0.0, 0.0)),
                           self.blk(8, 2, (0.0, 0.0, 1000.0), (0.0, 0.0, 0.0)))
            if ms == 800:
                data += self.shot(ms, 7, (0.0, 0.0, 1.0))
            if ms == 900:
                data += self.hit(ms, 8, 7)
        o = self.stats_of(data)[7]
        self.assertEqual(o["turn_ms"]["n"], 2)
        self.assertEqual(o["turns_after_hit"], {"n": 1, "share": 0.5})
        self.assertNotIn(8, self.stats_of(data), "a bot only with --bots")
        self.assertIn(8, self.stats_of(data, bots=True))

    def test_a_steady_change_holds_its_new_direction(self):
        # +x until 1000, one jittery sample at 1500 (-x for a single sample), -x from 2000 on
        data = header() + player(7) + player(8, bot=1, team=2)
        for ms in range(0, 3001, 50):
            vx = -100.0 if ms >= 2000 or ms == 1500 else 100.0
            data += sample(ms, self.blk(7, 1, (0.0, 0.0, 0.0), (vx, 0.0, 0.0)),
                           self.blk(8, 2, (0.0, 0.0, 1000.0), (0.0, 0.0, 0.0)))
            if ms in (1000, 2000):
                data += self.shot(ms, 7, (0.0, 0.0, 1.0))
        o = self.stats_of(data)[7]
        self.assertEqual(o["turn_ms"]["n"], 3, "the plain count takes the jitter twice")
        self.assertEqual(o["steady_turn_ms"]["n"], 1)
        self.assertEqual(o["steady_turn_ms"]["median"], 2000)

    def test_first_contact_to_first_shot(self):
        data = header() + player(7) + player(8, bot=1, team=2) + player(9, bot=1, team=2)
        data += sample(0, self.blk(7, 1, (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)))
        data += self.sight(500, (7, 8))
        data += self.sight(600, (7, 8), (7, 9))  # the viewer was busy: no new contact
        data += self.shot(800, 7, (0.0, 0.0, 1.0))
        data += self.sight(5000)
        data += self.sight(6000, (7, 9))
        data += self.shot(9500, 7, (0.0, 0.0, 1.0))  # beyond the window: none
        o = self.stats_of(data)[7]
        self.assertEqual(o["first_shot_ms"]["n"], 1)
        self.assertEqual(o["first_shot_ms"]["median"], 300)

    def test_the_aim_error_by_the_foes_angular_speed(self):
        data = header() + player(7) + player(8, bot=1, team=2)
        data += sample(0, self.blk(7, 1, (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)),
                       self.blk(8, 2, (0.0, 0.0, 1000.0), (0.0, 0.0, 0.0)))
        data += self.shot(20, 7, (0.1, 0.0, 1.0))
        data += sample(50, self.blk(7, 1, (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)),
                       self.blk(8, 2, (0.0, 0.0, 1000.0), (500.0, 0.0, 0.0)))
        data += self.shot(70, 7, (0.0, 0.0, 1.0))
        a = self.stats_of(data)[7]["aim_error_deg"]
        self.assertEqual(set(a), {"<10", "<30"})
        self.assertAlmostEqual(a["<10"]["median"], 5.71, places=2)
        self.assertEqual(a["<30"]["median"], 0.0)

    def test_a_burst_with_one_accepted_hit_reads_one_fifth(self):
        # five shots 100 ms apart, one accepted hit (in the tick of the third) and one refused
        data = header() + player(7) + player(8, bot=1, team=2)
        data += sample(0, self.blk(7, 1, (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)),
                       self.blk(8, 2, (0.0, 0.0, 1000.0), (0.0, 0.0, 0.0)))
        for ms in (100, 200, 300, 400, 500):
            data += self.shot(ms, 7, (0.0, 0.0, 1.0))
            if ms == 300:
                data += self.hit(ms, 7, 8)
            if ms == 400:
                data += rec(mr.HIT, t(ms, bytes([7, 8, 0, 0]) + struct.pack("<fH", 0.0, 3) + bytes([2]) + b"no"))
        o = self.stats_of(data)[7]
        self.assertEqual(o["shots"], 5)
        self.assertEqual(o["accepted_hits"], 1)
        self.assertEqual(o["accepted_per_shot"], 0.2)
        self.assertEqual(o["accepted_per_shot_by_band"]["<1500.0"], {"shots": 5, "accepted": 1, "per_shot": 0.2})
        old = o["near_hit_share_by_band"]["<1500.0"]
        self.assertEqual(old["near_hit"], 3, "the windowed count marks three shots of the burst for one hit")
        self.assertGreater(old["share"], o["accepted_per_shot"])
        self.assertNotIn("accuracy_by_band", o, "the windowed number is not called an accuracy")
        code, out, _ = self.run_tool("stats", self.file(data))
        self.assertEqual(code, 0)
        self.assertIn("1 accepted hits / 5 shots (0.2 per shot)", out)

    def test_a_whole_file_reads_with_its_trailer(self):
        data = header() + player() + sample(0, block()) + rec(mr.TRAILER, struct.pack("<5I", 1, 0, 0, 0, 3))
        r = self.read(data)
        self.assertFalse(r.cut)
        self.assertEqual(r.trailer["players_not_recorded"], 3)
        # the cap flag (the sixth word)
        data = header() + player() + sample(0, block()) + rec(mr.TRAILER, struct.pack("<6I", 1, 0, 0, 0, 0, 1))
        r = self.read(data)
        self.assertTrue(r.trailer["capped"])
        code, out, _ = self.run_tool("info", self.file(data, "capped.dcrec"))
        self.assertIn("the file reached its cap", out)

    def test_players_are_shown_by_their_in_game_names(self):
        data = header() + player(7, name="Ann_é") + player(8, bot=1, team=2, name="Bot3") + self.idle(100)
        r = self.read(data)
        self.assertEqual(r.players[7], {"name": "Ann_é", "bot": False, "team": 1})
        self.assertEqual(r.players[8]["name"], "Bot3")
        code, out, _ = self.run_tool("info", self.file(data))
        self.assertEqual(code, 0)
        self.assertIn("#7 Ann_é team 1, #8 Bot3 (bot) team 2", out)
        code, out, _ = self.run_tool("stats", self.file(data), "--bots")
        self.assertIn("#8 Bot3 (bot)", out)
        # a PLAYER record without a name (three bytes) still reads
        r = self.read(header() + rec(mr.PLAYER, t(0, bytes([7, 0, 1]))) + sample(0, block()))
        self.assertFalse(r.cut)
        self.assertEqual(r.players[7]["name"], "")

    # reloads, health changes and sounds
    @staticmethod
    def reload(ms, num, empty, weapon=3):
        return rec(mr.RELOAD, t(ms, struct.pack("<BHB", num, weapon, empty)))

    @staticmethod
    def health(ms, num, hp):
        return rec(mr.HEALTH, t(ms, struct.pack("<BH", num, hp)))

    @staticmethod
    def sound(ms, num, kind, pos):
        return rec(mr.SOUND, t(ms, bytes([num, kind]) + struct.pack("<3f", *pos)))

    @staticmethod
    def death(ms, victim, killer):
        return rec(mr.DEATH, t(ms, bytes([victim, killer]) + struct.pack("<H", 3) + bytes([0])))

    def idle(self, upto, step=50):
        """Player 7 (human, team 1) and bot 8 (team 2) standing still, a sample every `step` ms."""
        out = b""
        for ms in range(0, upto + 1, step):
            out += sample(ms, self.blk(7, 1, (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)),
                          self.blk(8, 2, (0.0, 0.0, 1000.0), (0.0, 0.0, 0.0)))
        return out

    def test_a_kill_on_one_hit_has_no_time_and_is_counted_apart(self):
        # 7 kills 8 on his second hit (600 ms after his first) and 9 on his only hit (a foe others had hurt)
        data = (header() + player(7) + player(8, bot=1, team=2) + player(9, bot=1, team=2) + self.idle(2000)
                + self.hit(400, 7, 8) + self.hit(1000, 7, 8) + self.death(1000, 8, 7)
                + self.hit(1500, 7, 9) + self.death(1500, 9, 7))
        o = self.stats_of(data)[7]
        self.assertNotIn("ttk_ms", o, "no field that reads a one-hit kill as 0 ms")
        self.assertEqual(o["first_hit_to_kill_ms"], {"n": 1, "median": 600, "one_hit_kills": 1})

    def test_the_new_records_are_read_and_counted_by_info(self):
        data = (header() + player(7) + player(8, bot=1, team=2) + self.idle(100) + self.reload(60, 7, 1)
                + self.health(60, 7, 80) + self.health(70, 8, 55) + self.sound(80, 7, 3, (1.0, 2.0, 3.0)))
        r = self.read(data)
        self.assertFalse(r.cut)
        kinds = [k for k, _, _ in r.events]
        self.assertEqual(kinds, ["reload", "health", "health", "sound"])
        self.assertEqual(r.events[0][2], {"num": 7, "weapon": 3, "empty": True})
        self.assertEqual(r.events[1][2], {"num": 7, "hp": 80})
        self.assertEqual(r.events[3][2], {"num": 7, "what": "jump", "pos": (1.0, 2.0, 3.0)})
        code, out, _ = self.run_tool("info", self.file(data))
        self.assertEqual(code, 0)
        self.assertIn("newer records: reloads 1, health changes 2, sounds 1; zoom not recorded", out)
        # a file of an older writer says so
        code, out, _ = self.run_tool("info", self.file(header() + player(7) + self.idle(100), "old.dcrec"))
        self.assertIn("reloads, health changes, sounds, zoom: not recorded", out)

    def test_short_bodies_of_the_new_records_cut_the_reading(self):
        good = header() + player() + sample(0, block())
        for bad in [rec(mr.RELOAD, t(50, b"\x07\x03\x00")), rec(mr.HEALTH, t(50, b"\x07\x03")),
                    rec(mr.SOUND, t(50, b"\x07\x01" + b"\x00" * 11))]:
            r = self.read(good + bad + sample(100, block()))
            self.assertTrue(r.cut, bad)
            self.assertEqual(len(r.samples), 1, bad)

    def test_an_older_file_says_not_recorded_in_its_stats(self):
        data = header() + player(7) + player(8, bot=1, team=2) + self.idle(1000)
        o = self.stats_of(data)[7]
        for key in ("reloads", "health", "heard_shots"):
            self.assertEqual(o[key], {"recorded": False})
        code, out, _ = self.run_tool("stats", self.file(data))
        self.assertEqual(code, 0)
        for line in ("reloads: not recorded", "health: not recorded", "heard shots: not recorded"):
            self.assertIn(line, out)

    def test_reloads_a_minute_and_their_shares(self):
        data = header() + player(7) + player(8, bot=1, team=2) + self.idle(60000, 100)
        data += self.sight(1000, (7, 8)) + self.sight(2000)
        data += self.reload(1500, 7, 1)             # foe in sight, empty
        data += self.death(2500, 8, 7)              # his kill
        data += self.reload(3000, 7, 0)             # 500 ms after the kill
        data += self.reload(30000, 7, 0)            # none of the three
        data += self.reload(31000, 8, 1)            # the bot's, not his
        o = self.stats_of(data)[7]["reloads"]
        self.assertEqual((o["recorded"], o["n"], o["per_min"]), (True, 3, 3.0))
        self.assertEqual(o["foe_in_sight"], {"n": 3, "count": 1, "share": 0.333})
        self.assertEqual(o["after_kill"], {"n": 3, "count": 1, "share": 0.333})
        self.assertEqual(o["empty"], {"n": 3, "count": 1, "share": 0.333})
        b = self.stats_of(data, bots=True)[8]["reloads"]
        self.assertEqual((b["n"], b["empty"]["count"]), (1, 1))
        code, out, _ = self.run_tool("stats", self.file(data))
        self.assertIn("reloads: 3 (3.0 a minute", out)
        self.assertIn("with an empty magazine 33% (1 of 3)", out)

    def test_health_at_the_first_shot_of_a_fight_and_what_he_did_under_forty(self):
        data = header() + player(7) + player(8, bot=1, team=2) + self.idle(12000, 100)
        data += self.health(0, 7, 100) + self.health(0, 8, 100)
        data += self.shot(500, 7, (0.0, 0.0, 1.0))      # first shot of a fight: health 100
        data += self.shot(600, 7, (0.0, 0.0, 1.0))      # the same fight
        data += self.sight(900, (7, 8))
        data += self.health(1000, 7, 30)                # under 40, a foe in sight
        data += self.shot(1500, 7, (0.0, 0.0, 1.0))     # kept shooting (900 ms after the last: still the same fight)
        data += self.sight(1800)                        # and broke line of sight
        data += self.shot(8000, 7, (0.0, 0.0, 1.0))     # a new fight at 30
        data += self.health(9000, 7, 100)               # respawned
        data += self.health(10000, 7, 35)               # under 40 again: nothing after it
        o = self.stats_of(data)[7]["health"]
        self.assertEqual((o["n"], o["median"], o["p10"]), (2, 65.0, 37.0))
        u = o["under_40"]
        self.assertEqual(u["n"], 2)
        self.assertEqual(u["kept_shooting"], {"n": 2, "count": 1, "share": 0.5})
        self.assertEqual(u["broke_line_of_sight"], {"n": 1, "count": 1, "share": 1.0})
        code, out, _ = self.run_tool("stats", self.file(data))
        self.assertIn("kept shooting 50% (1 of 2), broke line of sight 100% (1 of 1)", out)

    @staticmethod
    def blky(num, team, pos, yaw):
        return mr.BLOCK.pack(num, 2, team, 0, 3, *pos, 0.0, 0.0, 0.0, yaw, 0.0)

    def test_a_foe_shot_he_could_not_see_and_whether_his_view_turned(self):
        half = math.pi / 2
        data = header() + player(7) + player(8, bot=1, team=2) + player(9, bot=0, team=1)
        for ms in range(0, 12001, 50):
            yaw = half if 1500 <= ms < 3000 else 0.0   # he turns toward +x at 1500 and back at 3000
            data += sample(ms, self.blky(7, 1, (0.0, 0.0, 0.0), yaw), self.blky(8, 2, (0.0, 0.0, 1000.0), 0.0),
                           self.blky(9, 1, (0.0, 0.0, -500.0), 0.0))
        # the view's form is found from his own shots (yaw 0 looks along +z, yaw pi/2 along +x)
        data += self.shot(100, 7, (0.0, 0.0, 1.0)) + self.shot(2000, 7, (1.0, 0.0, 0.0))
        foe, east = 8, (2000.0, 0.0, 0.0)
        data += self.sound(1000, foe, 2, east)                  # turned within 500 ms: counts, turned
        data += self.sound(4000, foe, 2, east)                  # never turned: counts
        data += self.sound(6000, foe, 2, (3000.0, 0.0, 0.0))    # out of range
        data += self.sight(7900, (7, 8)) + self.sound(8000, foe, 2, east) + self.sight(8100)  # he saw him
        data += self.sound(10000, 9, 2, east)                   # a team mate
        data += self.sound(11000, foe, 2, (0.0, 0.0, 2000.0))   # ahead: already facing it
        data += self.sound(11500, foe, 1, east)                 # a step is not a shot
        o = self.stats_of(data)[7]["heard_shots"]
        self.assertEqual((o["recorded"], o["n"], o["count"], o["share"]), (True, 2, 1, 0.5))
        code, out, _ = self.run_tool("stats", self.file(data))
        self.assertIn("turned toward the sound within 1.5 s: 50% (1 of 2)", out)

    def heard_file(self, yaw_at):
        """7 (team 1) at the origin with the view yaw_at(ms); foe 8 (team 2) fires once at 10 s from the east, unseen;
        7's own shots at 0 and 300 ms fix the view's form (yaw 0 looks along +z, pi/2 along +x)."""
        data = header() + player(7) + player(8, bot=1, team=2)
        for ms in range(0, 20001, 50):
            data += sample(ms, self.blky(7, 1, (0.0, 0.0, 0.0), yaw_at(ms)),
                           self.blky(8, 2, (0.0, 0.0, 1000.0), 0.0))
        data += self.shot(0, 7, (0.0, 0.0, 1.0)) + self.shot(300, 7, (1.0, 0.0, 0.0))
        data += self.sound(10000, 8, 2, (2000.0, 0.0, 0.0)) + self.sight(0)
        return data

    def test_heard_turned_is_measured_against_a_control_with_no_shot(self):
        # a view that spins once every 1.2 s comes near any bearing in 1.5 s, shot or no shot: no difference
        spin = lambda ms: (2 * math.pi * ms / 1200.0 + math.pi) % (2 * math.pi) - math.pi  # noqa: E731
        o = self.stats_of(self.heard_file(spin))[7]["heard_shots"]
        self.assertEqual((o["n"], o["count"]), (1, 1))
        self.assertEqual(o["control"], {"n": 4, "count": 4, "share": 1.0})
        self.assertEqual(o["difference"], 0.0)
        # a view that turns east only after the shot: all of it is the sound's
        turn = lambda ms: math.pi / 2 if 10200 <= ms < 11000 or 300 <= ms < 350 else 0.0  # noqa: E731
        o = self.stats_of(self.heard_file(turn))[7]["heard_shots"]
        self.assertEqual((o["n"], o["count"], o["control"]["n"], o["control"]["count"]), (1, 1, 4, 0))
        self.assertEqual(o["difference"], 1.0)
        code, out, _ = self.run_tool("stats", self.file(self.heard_file(turn)))
        self.assertEqual(code, 0)
        self.assertIn("100% (1 of 1); control (the same place, no shot): 0% (0 of 4); difference +100 points", out)

    def test_a_control_moment_near_another_foe_shot_is_left_out(self):
        data = self.heard_file(lambda ms: 0.0) + self.sound(14500, 8, 2, (-2000.0, 0.0, 0.0))
        o = self.stats_of(data)[7]["heard_shots"]
        # the shot at 14.5 s is heard too; its own controls at 8.5 / 10.5 s meet the first shot (10 s), 18.5 s is
        # kept and 20.5 s is left out (its window passes the file's end); 10 s loses 14 and 16 s
        self.assertEqual(o["n"], 2)
        self.assertEqual(o["control"]["n"], 2 + 1)

    def test_first_contact_to_first_shot_near_and_in_sight(self):
        data = header() + player(7) + player(8, bot=1, team=2) + player(9, bot=1, team=2)
        for ms in range(0, 12001, 100):
            data += sample(ms, self.blk(7, 1, (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)),
                           self.blk(8, 2, (0.0, 0.0, 1000.0), (0.0, 0.0, 0.0)),
                           self.blk(9, 2, (0.0, 0.0, 2000.0), (0.0, 0.0, 0.0)))
        data += self.sight(500, (7, 8)) + self.shot(800, 7, (0.0, 0.0, 1.0)) + self.sight(2000)
        data += self.sight(6000, (7, 9)) + self.shot(6300, 7, (0.0, 0.0, 1.0)) + self.sight(7000)  # 2000 units away
        data += self.sight(10000, (7, 8)) + self.sight(10100) + self.shot(10200, 7, (0.0, 0.0, 1.0))  # lost first
        o = self.stats_of(data)[7]
        self.assertEqual(o["first_shot_ms"]["n"], 3, "the old measure keeps every contact")
        near = o["first_shot_near_ms"]
        self.assertEqual((near["range"], near["contacts"], near["n"], near["median"]), (1200.0, 2, 1, 300))
        wide = mr.stats([self.read(data)], [500.0], contact_range=2500.0)[0]["first_shot_near_ms"]
        self.assertEqual((wide["contacts"], wide["n"]), (3, 2))
        code, out, _ = self.run_tool("stats", self.file(data), "--contact-range", "2500")
        self.assertEqual(code, 0)
        self.assertIn("first contact within 2500 units to first shot", out)
        self.assertIn("--contact-range", self.refused(data, "--contact-range", "nan", cmd="stats"))

    # compare
    def compare_file(self):
        """Four minutes: the person Ann (7) hits 2, 4, 6, 8 of his 10 shots a minute; the bots hum1 (8) 5 of 10, cls1
        (9) 2 of 10, Odd5 (10) 3 of 10; every one alive all the time."""
        data = (header() + player(7, name="Ann") + player(8, bot=1, team=2, name="hum1")
                + player(9, bot=1, team=2, name="cls1") + player(10, bot=1, team=2, name="Odd5"))
        for ms in range(0, 240001, 250):
            data += sample(ms, *(self.blk(n, 1 if n == 7 else 2, (0.0, 0.0, 100.0 * n), (0.0, 0.0, 0.0))
                                 for n in (7, 8, 9, 10)))
        for minute in range(4):
            base = minute * 60000 + 1000
            for num, hits in ((7, 2 * (minute + 1)), (8, 5), (9, 2), (10, 3)):
                for i in range(10):
                    ms = base + i * 2000 + num * 10
                    data += self.shot(ms, num, (0.0, 0.0, 1.0))
                    if i < hits:
                        data += self.hit(ms, num, 8 if num == 7 else 7)
        return data

    def test_compare_groups_the_people_and_the_bots_by_style(self):
        p = self.file(self.compare_file())
        code, out, err = self.run_tool("compare", p, "--style-map", "hum*=human,CLS1=classic", "--json")
        self.assertEqual(code, 0, err)
        c = json.loads(out)
        self.assertEqual(list(c["groups"]), ["PEOPLE", "classic", "human", "bots"])
        self.assertEqual(c["groups"]["PEOPLE"], {"players": 1, "names": ["Ann"]})
        m = next(x for x in c["measures"] if x["measure"] == "hits_per_shot")
        self.assertEqual(m["groups"]["PEOPLE"]["n"], 4)
        self.assertAlmostEqual(m["groups"]["PEOPLE"]["median"], 0.5)
        self.assertAlmostEqual(m["groups"]["PEOPLE"]["q1"], 0.35)
        self.assertAlmostEqual(m["groups"]["human"]["median"], 0.5)
        # the distance in the people's middle half (0.65 - 0.35)
        self.assertEqual(m["distance"], {"classic": -1.0, "human": 0.0, "bots": -0.67})
        k = next(x for x in c["measures"] if x["measure"] == "kills_per_min")
        self.assertEqual(k["groups"]["human"]["n"], 4)
        code, out, _ = self.run_tool("compare", p, "--style-map", "hum*=human,cls1=classic")
        self.assertEqual(code, 0)
        self.assertIn("PEOPLE 1 (Ann), classic 1, human 1, bots 1", out)
        row = next(line for line in out.splitlines() if line.startswith("hits per shot"))
        self.assertIn("0.50 [0.35..0.65] 4", row)
        self.assertIn("0.20 [0.20..0.20] 4 d -1.0", row)
        self.assertLess(max(len(line) for line in out.splitlines()), 150, "short enough to read")

    # movement
    @staticmethod
    def blkm(num, stance, pos, vel, yaw=0.0):
        return mr.BLOCK.pack(num, 2, 1, stance, 3, *pos, *vel, yaw, 0.0)

    def test_movement_jumps_stops_turns_and_stances(self):
        """Ten seconds of player 7 at 20 samples a second: runs at 285 u/s along x (yaw still) for 2 s, jumps from the
        ground (0.5 s in the air), runs on, steps off a ledge (in the air falling: no jump), stands 1 s (a stop),
        crouches 1 s while turning 90 deg/s and fires once crouched, runs again; then a shot at 9.5 s puts the
        last 1.5 s .. on in a fight."""
        data = header() + player(7, name="Ann")
        x = 0.0
        for ms in range(0, 10001, 50):
            s = ms / 1000.0
            stance, vel, yaw = 0, (285.0, 0.0, 0.0), 0.0
            if 2.0 <= s < 2.5:
                stance, vel = 2, (285.0, 300.0 if s < 2.05 else -100.0, 0.0)
            elif 4.0 <= s < 4.3:
                stance, vel = 2, (285.0, -200.0, 0.0)
            elif 5.0 <= s < 6.0:
                vel = (0.0, 0.0, 0.0)
            elif 6.0 <= s < 7.0:
                stance, vel, yaw = 1, (0.0, 0.0, 0.0), math.radians(90.0 * (s - 6.0))
            elif s >= 7.0:
                yaw = math.radians(90.0)
            x += vel[0] * 0.05
            data += sample(ms, self.blkm(7, stance, (x, 0.0, 0.0), vel, yaw))
        data += self.shot(6500, 7, (1.0, 0.0, 0.0)) + self.shot(9500, 7, (1.0, 0.0, 0.0))
        o = self.stats_of(data)[7]
        mv, m = o["raw"]["move"], o["movement"]
        self.assertEqual(mv["jumps_travel"] + mv["jumps_fight"], 1, "a jump, not the fall off the ledge")
        self.assertEqual(mv["jumps_travel"], 1)
        self.assertEqual(len(mv["stops"]), 1)
        self.assertAlmostEqual(mv["stops"][0], 1950, delta=60)
        self.assertAlmostEqual(m["crouch"], 20 / 201, places=3)
        self.assertAlmostEqual(m["air"], 16 / 201, places=3)
        self.assertEqual((mv["shots"], mv["shots_crouch"], mv["shots_air"]), (2, 1, 0))
        self.assertAlmostEqual(m["speed"]["median"], 285.0, delta=1)
        # the turn at 90 deg/s was in a fight (the shot at 6.5 s): travelling the view is held still
        self.assertEqual(m["view_held"], 1.0)
        self.assertGreater(mv["fight_ms"], 4000)
        self.assertTrue(all(1.0 <= v < 1.01 for v in mv["straight"]), mv["straight"])

    def test_compare_shows_movement_and_where_they_go(self):
        data = (header() + player(7, name="Ann") + player(8, bot=1, team=2, name="hum1"))
        for ms in range(0, 60001, 50):
            j = 2 if ms % 3000 == 50 else 0
            data += sample(ms, self.blkm(7, j, (ms / 10.0, 0.0, 0.0), (285.0, 300.0 if j else 0.0, 0.0)),
                           self.blkm(8, 0, (ms / 20.0, 0.0, 100.0), (142.0, 0.0, 0.0)))
        code, out, err = self.run_tool("compare", self.file(data), "--style-map", "hum*=human", "--json")
        self.assertEqual(code, 0, err)
        c = json.loads(out)
        j = next(x for x in c["measures"] if x["measure"] == "jumps_per_min")
        self.assertAlmostEqual(j["groups"]["PEOPLE"]["per_min"], 20.0, delta=0.5)
        self.assertEqual(j["groups"]["human"]["per_min"], 0.0)
        sp = next(x for x in c["measures"] if x["measure"] == "speed")
        self.assertAlmostEqual(sp["groups"]["PEOPLE"]["p90"], 285.0, delta=1)
        self.assertGreater(c["overlap"]["Synth"]["human"], 0.0)
        self.assertAlmostEqual(c["overlap"]["Synth"]["human"], 0.5, delta=0.05, msg="half the person's places")
        code, out, _ = self.run_tool("compare", self.file(data), "--style-map", "hum*=human")
        self.assertIn("jumps a minute", out)
        self.assertIn("where they go, Synth", out)

    def test_trigger_aim_at_the_shot_view_between_shots_and_bursts(self):
        """Player 7 at the origin sees 8 standing 1000 units off along +z. He fires a burst of three 100 ms apart at
        2 degrees off the line, then one shot 1 s later at 4 degrees off; between them his view looks 30 degrees away."""
        data = header() + player(7, name="Ann") + player(8, bot=1, team=2, name="b8")
        for ms in range(0, 3001, 50):
            yaw = math.radians(30.0) if 1300 <= ms <= 1900 else 0.0
            data += sample(ms, self.blky(7, 1, (0.0, 0.0, 0.0), yaw), self.blky(8, 2, (0.0, 0.0, 1000.0), 0.0))
        data += self.sight(0, (7, 8))
        off = lambda deg: (math.sin(math.radians(deg)), 0.0, math.cos(math.radians(deg)))  # noqa: E731
        for ms in (1000, 1100, 1200):
            data += self.shot(ms, 7, off(2.0))
        data += self.shot(2200, 7, off(4.0))
        tr = self.stats_of(data)[7]["raw"]["trigger"]
        self.assertEqual([round(x, 1) for x in tr["fire_err_deg"]], [2.0, 2.0, 2.0, 4.0])
        self.assertAlmostEqual(tr["fire_err_u"][0], math.radians(2.0) * 1000.0, delta=0.5)
        self.assertEqual(tr["burst_len"], [3, 1])
        self.assertEqual(tr["shot_gap_ms"], [100, 100])
        # 150..1000 ms after a shot and not just before the next: 1350..1900 looking away (30), 1950..2000 back on (0)
        self.assertEqual(sorted(set(round(x) for x in tr["hold_err_deg"])), [0, 30])
        self.assertGreater(tr["hold_err_deg"].count(30.0) if 30.0 in tr["hold_err_deg"] else
                           sum(1 for x in tr["hold_err_deg"] if round(x) == 30), 8)

    def test_crosshair_stretches_swaps_without_a_shot_and_the_head_share(self):
        """Player 7 at the origin sees 8 (1000 units along +z) and 9 (1000 along +x). His view is on 8 until 500 ms,
        on 9 from 550 to 1000, on 8 again from 1050 and he fires at 1300; two of his three hits are on the head."""
        data = header() + player(7, name="Ann") + player(8, bot=1, team=2, name="b8") + player(9, bot=1, team=2,
                                                                                         name="b9")
        for ms in range(0, 2001, 50):
            yaw = math.radians(90.0) if 550 <= ms <= 1000 else 0.0
            data += sample(ms, self.blky(7, 1, (0.0, 0.0, 0.0), yaw), self.blky(8, 2, (0.0, 0.0, 1000.0), 0.0),
                           self.blky(9, 2, (1000.0, 0.0, 0.0), 0.0))
        data += self.sight(0, (7, 8), (7, 9))
        data += self.shot(1300, 7, (0.0, 0.0, 1.0))
        head = lambda ms, zone: rec(mr.HIT, t(ms, bytes([7, 8, zone, 1]) + struct.pack("<fH", 25.0, 3) + bytes([2])  # noqa: E731
                                              + b"ok"))
        data += head(1350, 1) + head(1400, 1) + head(1450, 3)
        o = self.stats_of(data)[7]
        tr, mv = o["raw"]["trigger"], o["raw"]["move"]
        self.assertEqual((tr["stretches"], tr["stretch_fired"], tr["swaps"]), (3, 1, 2))
        self.assertEqual(tr["in_sight_ms"], 2000)
        self.assertEqual((mv["hits_by"], mv["heads_by"]), (3, 2))

    def test_pressed_at_a_wall_and_the_knife_out_travelling(self):
        """Player 7 runs along x for 1 s with the knife (weapon 0), then pushes on at 285 u/s into a wall for 1 s
        (his place stays), then a gun for 1 s running."""
        data = header() + player(7, name="Ann")
        x = 0.0
        for ms in range(0, 3001, 50):
            if not 1000 < ms <= 2000:
                x += 285.0 * 0.05
            w = 0 if ms <= 1000 else 3
            data += sample(ms, mr.BLOCK.pack(7, 2, 1, 0, w, x, 0.0, 0.0, 285.0, 0.0, 0.0, 0.0, 0.0))
        mv = self.stats_of(data)[7]["raw"]["move"]
        # the knife in 20 of the 60 steps travelling (the first sample has no step before it)
        self.assertEqual((mv["knife_travel"], mv["travel_n"]), (20, 60))
        # the press shows once 300 ms of it have passed: 1300 .. 2000 (and the step into 2050 still made no way)
        self.assertAlmostEqual(mv["pressed_ms"], 750, delta=100)

    def test_compare_style_rules_from_a_file_and_bad_rules(self):
        rules = self.file(b"# the lobby's groups\r\nhum*=human\ncls*=classic\n", "styles.txt")
        code, out, err = self.run_tool("compare", self.file(self.compare_file()), "--style-file", rules, "--json")
        self.assertEqual(code, 0, err)
        self.assertEqual(list(json.loads(out)["groups"]), ["PEOPLE", "classic", "human", "bots"])
        self.assertEqual(mr.style_of("hum12", mr.style_rules(["hum*=human"])), "human")
        self.assertIsNone(mr.style_of("human", mr.style_rules(["hum*=human"])), "a prefix takes digits after it")
        for bad in ("hum1", "=human", "hum1=", "x=PEOPLE", "x=a b"):
            err = self.refused(self.compare_file(), "--style-map", bad, cmd="compare")
            self.assertIn("style rule", err)

    def test_compare_without_people_says_so(self):
        data = header() + player(8, bot=1, team=2, name="hum1") + player(9, bot=1, team=1, name="cls1")
        data += self.idle(1000)
        code, out, _ = self.run_tool("compare", self.file(data))
        self.assertEqual(code, 0)
        self.assertIn("no person in these files", out)

    # objective acts (DSV-720)
    @staticmethod
    def act(ms, num, word, other=0xFF, team=0, at=None, why=""):
        body = bytes([num, len(word)]) + word.encode() + bytes([other, team, 0 if at is None else 1])
        body += struct.pack("<3f", *(at or (0.0, 0.0, 0.0))) + bytes([len(why)]) + why.encode()
        return rec(mr.OBJECTIVE, t(ms, body))

    def test_an_act_reads_its_players_team_place_and_why_and_an_old_record_still_reads(self):
        data = (header() + player(7) + player(8, bot=1, team=2) + self.idle(1000)
                + rec(mr.OBJECTIVE, t(100, bytes([7, 5]) + b"plant"))  # the older layout
                + self.act(200, 8, "infected", other=7, team=2, at=(1.0, 2.0, 3.0), why="claws")
                + self.act(300, 0xFF, "round_end", team=1, why="eliminated")
                + rec(mr.OBJECTIVE, t(400, bytes([7, 5]) + b"plant" + b"\x01\x02")))  # cut extra: word only
        r = self.read(data)
        self.assertFalse(r.cut)
        self.assertEqual(mr.objective_acts(r), [
            (100, "plant", 7, None, 0, None, ""),
            (200, "infected", 8, 7, 2, (1.0, 2.0, 3.0), "claws"),
            (300, "round_end", None, None, 1, None, "eliminated"),
            (400, "plant", 7, None, 0, None, ""),
        ])
        o = mr.objectives(r)
        self.assertEqual(o["players"][7], {"plant": 2, "infected_others": 1})
        self.assertEqual(o["rounds"], [{"t": 300, "win": 1, "why": "eliminated"}])
        code, out, err = self.run_tool("objectives", self.file(data))
        self.assertEqual(code, 0, err)
        self.assertIn("infected       P8               by P7 team 2 at (1, 2, 3) (claws)", out)
        self.assertIn("round ends: eliminated (win 1)", out)

    def test_a_carry_counts_captured_only_when_the_same_carrier_captures(self):
        data = (header() + player(7) + player(8, bot=1, team=2) + self.idle(1000)
                + self.act(100, 7, "flag_taken", team=2) + self.act(200, 7, "flag_dropped", team=2, why="killed")
                + self.act(300, 8, "flag_returned", team=2) + self.act(400, 7, "flag_taken", team=2)
                + self.act(500, 7, "flag_captured", team=2))
        o = mr.objectives(self.read(data))
        self.assertEqual(o["players"][7], {"flag_taken": 2, "flag_dropped": 1, "flag_captured": 1,
                                           "carries_captured": 1})
        self.assertEqual(o["players"][8], {"flag_returned": 1})

    def test_compare_adds_its_own_block_of_acts_and_none_without_acts(self):
        base = header() + player(7) + player(8, bot=1, team=2, name="hum1") + self.idle(60000, step=500)
        code, out, _ = self.run_tool("compare", self.file(base), "--style-map", "hum*=human")
        self.assertEqual(code, 0)
        self.assertNotIn("objective acts", out)
        data = base + self.act(100, 7, "flag_taken", team=2) + self.act(200, 7, "flag_captured", team=2)
        code, out, _ = self.run_tool("compare", self.file(data, "b.dcrec"), "--style-map", "hum*=human")
        self.assertEqual(code, 0)
        self.assertIn("objective acts (DSV-720)", out)
        self.assertRegex(out, r"flags taken a minute\s+1\.00 \(1 in 1\.0 min\)\s+0\.00 \(0 in 1\.0 min\)")
        self.assertRegex(out, r"carries captured %\s+100% of 1")
        code, out, _ = self.run_tool("compare", self.file(data, "c.dcrec"), "--json")
        rows = {m["measure"]: m for m in json.loads(out)["objectives"]}
        self.assertEqual(rows["flags_taken"]["groups"]["PEOPLE"]["n"], 1)


if __name__ == "__main__":
    unittest.main()
