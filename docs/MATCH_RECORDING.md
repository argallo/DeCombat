# Match recordings

The game server (`dc-dserver`) can record every match it runs into one file: how each player moves, aims and
shoots, 20 times a second, and the match's events, the objectives' included. The files are for tuning the bots
against how people play (`tools/match_recording.py stats`). Our own design (DSV-671..674 and DSV-720 in
`DC_DEFAULTS.md`).

## Turning it on

It is **off** by default: no recorder, no thread, no file, and nothing of it runs in the tick.

| where | how |
|---|---|
| the VPS (every game server the lobby starts) | one line in `/opt/decombat/config/decombat.env`: `DC_DSERVER__RECORD_DIR=/opt/decombat/logs/recordings`, then `sudo systemctl restart decombat-lobby` |
| `server.toml` | `[dserver]` `record_dir = "/opt/decombat/logs/recordings"` |
| one game server by hand | `dc-dserver ... -recorddir /abs/folder` |

Each game server reads the setting itself (the lobby's environment reaches the servers it starts). A host agent's
servers follow the host's own environment, never the lobby's. The folder must be an absolute path; it is made when
missing. The service user must be able to write it (on the VPS, under `/opt/decombat/logs`). A relative path is
refused with one line in the game server's log and the server runs without recording.

Caps (MiB; flags win over keys, keys over the defaults):

| key | flag | default | what |
|---|---|---|---|
| `dserver.record_max_mb` | `-recordmaxmb <n>` | 1024 | all recordings of the folder together |
| `dserver.record_file_mb` | `-recordfilemb <n>` | 64 | one recording |

Before a file opens, its writer removes the oldest recordings of the configured folder (any file there with the
`.dcrec` extension, whatever its name, by change time) until the rest plus one full file fits the folder's cap; no
other file of the folder is touched. A recording changed in the last 60 seconds is never removed: it may be another
game server's live match. A match that would pass the file cap stops being recorded there (the trailer says so, the
log says so once). Several game servers share one folder: each makes room for its own file when it opens and leaves
the others' live files alone, so the folder can pass its cap by up to one file cap per game server recording at that
moment.

The game server's start line says `match recorder ON: ...` with the folder and the caps. Each match logs
`match recording: started file <name>`.

## What a file holds

Play only, under the in-game name: positions, velocities, view angles, stance, the weapon row in hand, shots, hit
claims and their verdicts, deaths, spawns, thrown things, the objective acts (below), round changes, reloads,
health, the sounds a client could hear, and who could see whom. Each player's PLAYER record carries his in-game name
and whether he is a bot.

It never holds an account number, a login, an address, the room's name or any chat. A player is a number from 1
to 254 drawn at random for each file and never reused in it (a rejoin is a new number; joins past 254 are not
recorded). The file's NAME, `YYYYMMDD-HHMMSS-NNN.dcrec`, is the game server's start time (UTC) to the second and a
counter.

Bots and people are told apart by the lobby: its `user` line to the game server carries `bot=1` for a bot account (a
client that declared itself a bot, a `--test-bot-account`, or a login named `bot<digits>`). Without that token
(an older lobby, a game server started by hand) a name ending in `bot` and digits (`Bot3`, `PcBot12`) counts as a
bot.

## Cost

Off: one branch per tick. On: the tick reads a few fields per player per sample and batches the records of each
sample into one chunk; a writer thread does all file work (opening, removing old files, writing, flushing once a
second). The tick never waits for the disk: a full channel (256 chunks, about 12 s) drops whole samples and the
trailer counts them. A folder that cannot be made or written, a full disk, or a writer thread that stops, stops the
recording; the recorder then turns itself off for the rest of that game server's life with one log line (`match
recorder OFF for this server: ...`) and the match goes on. The folder is first opened when the first match starts,
so an unwritable folder shows as that one line at the first match's start, not at the server's start (whose line
only says the recorder is on). A server's stop waits at most 500 ms for its writer. Nothing a client receives changes.

Size: 38 bytes per player per sample plus 8, at 20 samples a second, about 0.8 KB per player per second before the
events. Measured on a 3-minute 8-bot team deathmatch: 1.30 MB in 179.5 s, about 7.2 KB a second or 0.43 MB a
minute (sounds are about a fifth of it); a 10-minute 12-player match is then about 6.5 MB.

## Format

All numbers little-endian.

- Header: `DCMR`, u16 format version (1), u16 length, then a one-line JSON text: `format`, `map`, `mode`,
  `mode_class`, `tick_hz`, `sample_hz`, `sight` (whether sight records come), `bounds` (the world box: min x, y, z,
  max x, y, z).
- Then records: u8 type, u16 payload length, payload. Every payload but the trailer starts with u32 `t` (ms since the
  file opened). An unknown type is skipped by its length; a cut last record is ignored.

| type | name | payload after `t` |
|---|---|---|
| 1 | PLAYER | u8 num, u8 bot, u8 team, u8 name length, the in-game name (UTF-8, at most 32 bytes) (a player's first appearance) |
| 2 | LEAVE | u8 num |
| 3 | SAMPLE | u8 n, then n blocks of 38 bytes: u8 num, u8 flags (1 bot, 2 alive, 8 fired since the last sample; 4 is not written), u8 team, u8 stance (0 stand, 1 crouch, 2 air, 3 ladder), u16 weapon row (0xFFFF none), f32 pos[3], f32 vel[3], f32 yaw, f32 pitch |
| 4 | SIGHT | u16 n, n pairs (u8 viewer, u8 seen enemy): the visibility layer's own last real sight within 250 ms; written when the set changes (only with visibility culling on) |
| 5 | SHOT | u8 num, u16 weapon, f32 dir[3], f32 origin[3] (one per trigger pull) |
| 6 | HIT | u8 by, u8 victim, u8 zone, u8 accepted, f32 damage taken (the health plus the armour it took; 0 on a refused claim), u16 weapon, u8 len, reason (`accepted`, or the hit counters' word); only on a victim still alive |
| 7 | DEATH | u8 victim, u8 killer (0xFF none), u16 weapon, u8 zone |
| 8 | SPAWN | u8 num, f32 pos[3], f32 yaw |
| 9 | THROW | u8 num, u16 weapon, f32 place[3] (where it ended) |
| 10 | OBJECTIVE | u8 num (0xFF: no player), u8 len, word; then u8 other (a second player, 0xFF none), u8 team, u8 has place, f32 place[3] (zeros without one), u8 len, why (see Objective acts) |
| 11 | ROUND | u8 kind (1 begin, 2 end), u16 round number, u8 winner (at an end) |
| 12 | RELOAD | u8 num, u16 weapon, u8 empty (1: the magazine was empty); one per reload notice that starts a reload (the magazine has room and rounds are carried; a notice on a full magazine writes nothing) |
| 13 | HEALTH | u8 num, u16 hp (rounded; when the player first shows and then only when it changes) |
| 14 | SOUND | u8 num, u8 kind (1 step, 2 shot, 3 jump, 4 land), f32 place[3] (a sound a client could hear: its source, not who heard it) |
| 255 | TRAILER | (no `t`) u32 samples written, u32 samples dropped, u32 records dropped, u32 last `t`, u32 players not recorded, u32 capped (1: the file reached its cap) |

No other type number is in use. HEALTH is checked once per player per sample. SOUND: a shot is written with its SHOT
(the place is the shot's origin); a jump comes from the jump event the server relays; steps and landings are derived
at the sample: a step for a player running (the run gait) on the ground at 100 units a second or more, at most one
every 400 ms per player; a landing when a sample finds him on the ground after one in the air. Aiming down sights is
not known to the server and is not recorded. Samples come 20 times a second on the server's clock whatever its tick
rate. Positions are world units, y up. A file without a trailer was cut; it is read up to its last whole record.

### Objective acts

The format stays version 1. An OBJECTIVE record of an older writer ends after its word. A reader that knows only
num and word skips the newer fields by the record's length. Words (team, place and why as written):

| word | mode | player, other | team | place | why |
|---|---|---|---|---|---|
| `flag_base` | CTF | none | the flag's | its base | (when the file opens) |
| `flag_taken` | CTF | the taker | the flag's | where it lay | `base` or `field` |
| `flag_dropped` | CTF | the carrier | the flag's | where it fell | `killed` or `left` |
| `flag_returned` | CTF | the returner, or none | the flag's | where it lay, or its base | `touch` or `timeout` |
| `flag_captured` | CTF | the carrier | the captured flag's | his place | |
| `bomb_site` | S&D family | none | 0 | the site's centre | (when the file opens) |
| `plant`, `defuse` | S&D family | the player | his | his place | |
| `exploded` | S&D family | the planter | attackers | the bomb | |
| `infected` | Quarantine | the turned player, the infector (none at the outbreak) | infected | his place | `outbreak` or `claws` |
| `survived` | Quarantine | a human alive at a round's end | humans | his place | |
| `intel_taken`, `intel_dropped`, `agent`, `upload` | Spy Hunt | the player | his | his place | |
| `agent_down` | Spy Hunt | (the round end only) | | | |
| `round_end` | every mode | none | the winner (0 a draw) | none | the rule (below) |

A `round_end` comes once per round, just before its ROUND end record. Its why is the rule that ended the round:

- `eliminated` or `time` (round modes);
- `goal` (a score goal) or `forfeit` (a side left);
- `captures` (CTF);
- `defused` or `exploded` (the bomb);
- `upload` or `agent_down` (Spy Hunt);
- `complete`, `time` or `failed` (co-op).

A round that ends otherwise (the warm-up's end, the server stopping) has none. Not recorded:

- Elimination and Fire Team acts beyond their round ends;
- the Spy Hunt cases' resets and its stage timers.

## Reader

Standard library Python:

- `python -I tools/match_recording.py info <file>`: the header, the players (number, name, bot, team), the duration,
  the samples and the drops.
- `python -I tools/match_recording.py heatmap <files...> --map <name> --out <csv>`: where the people stood.
- `python -I tools/match_recording.py stats <files...> [--bots] [--json]`: per person (`--bots`: every player):
  accepted hit claims per shot, overall and by range band; time between direction changes while fighting (plain and
  steady), the share of them within 300 ms after a hit taken; first contact (a foe enters his sight set while he saw
  no one) to his next shot; the flat aim error of each shot by the nearest foe's angular speed; the first hit to
  kill time (his first accepted hit on the victim to the death, over kills of two or more of his hits; a kill on one
  hit of his is counted apart as a one-hit kill, since it has no time) and engagement distance; reloads a minute
  and their shares (a foe in sight, just after his kill, an empty magazine);
  health at the first shot of a fight and what he did under 40; and of the foe shots he could hear but not see,
  the share after which his view turned toward the sound, next to a control: the same place at moments 4 and 6 s
  before and after the shot with no foe shot within 1.5 s of them (a moving player's view sweeps past bearings by
  itself, so the share alone is high for anyone; the difference is what the sound did). The first contact to first
  shot is given twice: every contact, and the near ones (`--contact-range`, default 1200 units: the foe that near at
  the contact and still in his sight set at the shot).
- `python -I tools/match_recording.py compare <files...> --style-map <rules> [--style-file <f>] [--json]`: the
  people (players not flagged as bots) against the bots, grouped by play style. Per measure: the median, the middle
  half and the count of each group, and `d`, each bot group's median minus the people's in the people's own middle
  half (`d +1.0`: one middle half above; within about 0.5 the bots play like the people there). Rates (hits per shot,
  kills, deaths and reloads a minute) are taken per player-minute (a minute with 5 shots, or 30 s alive); times,
  angles and distances pooled over events; shares pooled, their `d` in points. A measure with no data in any group
  is listed on one line at the end.

  The file does not say which bot plays which style. Give it as rules: `name=style` for one in-game name, or
  `prefix*=style` for a lobby bot group (its bots are named the prefix and a number), comma separated, or one a line
  in a `--style-file` (`#` starts a comment). The operator reads them off the admin dashboard's Bots tab: each group's
  card shows its name prefix and, for a human group, `play style human`; a group without it is classic. The pool's
  bots (`PoolBot<n>`) are always classic. For example `--style-map "Hum*=human,Cls*=classic,PoolBot*=classic"`. A bot
  no rule names is in the group `bots`. In the network lab the bots' own event logs name their style
  (`tools/style_ab.py`).

  When the files hold objective acts, `compare` ends with its own block of them per group:

  - flags taken, flags returned, bombs planted and defused, infections made and intel seized, each a minute alive;
  - the share of a player's flag carries he captured himself;
  - the share of the Quarantine round ends he lived through as a human.
- `python -I tools/match_recording.py objectives <files...> [--json]`: every objective act of each file in time
  order (time, word, player, other, team, place, why), each player's counts, and the round ends with their reasons.

Copy files off the VPS with `scp`; nothing else reads them.
