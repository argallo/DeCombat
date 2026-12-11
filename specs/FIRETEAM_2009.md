# FIRETEAM_2009: what the 2009 client expects for AI characters and co-op rooms (clean-room)

- **Scope:** client-side only. What the 2009 EU-test client renders, reads and expects for AI-controlled characters
  and for rooms of mode class 5 (the co-op mode): the character create form with its NPC tail, the health bar and
  icons, removal, animation and weapon expectations, the co-op messages of the room and round, the respawn rule,
  the result screen, the ROM data a co-op server needs and which of it the client reads (the mod surface), and the
  capture items that would settle what static analysis cannot. Nothing about how a server's AI behaves.
- **Author role:** spec author under the two-person rule (`specs/README.md`, `REFERENCE_TESTING.md` section 2).
  The findings F1-F6 of `docs/FIRETEAM_AI_DESIGN.md` were re-derived here from the binaries, not taken over;
  every point where this reading differs is listed in section 5 and staged in
  `staging/fireteam-spec_DESIGN_DIFF.md`.
- **Builds on:** `GAME_MESSAGES_2009_S2C.md` (cited `S2C §n`), `GAME_MESSAGES_2009_C2S.md` (`C2S §n`),
  `GAME_MODES_2009.md` (`GM-MODES §n`), `UDP_SESSION_2009_B.md` (`SESSION_B §n`), `FMT_DAT85.md`, `FMT_LTB.md`,
  `FMT_CRES_UI.md`.
- **Evidence of this file:** clean decompiler output `CShell.dll/<rva>.c` (cited `cshell+0x...`);
  read-only capstone disassembly of the user's `Game/CShell.dll` from a scratch script outside the tree (cited
  `DISASM cshell+0x...`); read-only scratch programs over our crates `dc-rez`, `dc-bute`, `dc-world` and `dc-model`
  that printed key names, section counts, class hashes and model structure counts of the user's ROM (cited
  `OBSERVED: ROM`, nothing copied); the CRes string table of the user's `Game/CRes.dll`, cited by resource id only.
  No capture of a co-op room exists and the reference stack has no AI, so nothing here is PROVEN-CAPTURE or
  REFERENCE-CONFIRMED.
- **Names:** all field, element and function names are ours. Engine and HUD singletons use the names of
  `S2C §1` (`hud_marker`, `hud_radar`, `hud_overview_map`, `hud_target_name`, `hud_respawn_token`,
  `hud_coop_result`, `local_player`, `roster`, `conn_mgr`, `engine_client`). ROM strings are given as key or
  section names where the task allows it (attribute keys, section families), as `sha:<sha256[:16]>/<len>`
  (`FMT_CRES_UI.md` convention) for entry names and world class names, and as CRes resource ids for texts.
- **Grades:** **PROVEN** = read in clean decompiler output with the control flow and the data both visible;
  **DISASM** = read in our own disassembly where decompiler output hides the operands (x87 code, pushed arguments, jump
  tables); **OBSERVED: ROM** = printed from the user's ROM by our crates; **PLAUSIBLE** = an inference that fits
  every piece of evidence but is not shown by it; **UNPROVEN** = open; **(proposed)** = a DeCombat rule suggestion
  that is not in `DC_DEFAULTS.md`.
- **Status:** DRAFT 1 (2026-10-25). Not validated against a capture (none exists; section 4 lists V-FT-1..V-FT-16).

## 0. Contents

1. The AI character on the wire (create form, tail, kind byte, health value, HUD entries, updates, removal,
   animation, weapon, hits)
2. Co-op room and round messages (class 5)
3. ROM data for a co-op server and what the client reads of it
4. Validation items V-FT-n and grade summary
5. Where this spec differs from the design document

## 1. The AI character on the wire

### 1.1 The class and the create path (PROVEN)

An AI character is a character world object (engine kind 1, `kind_byte` 0xc1, SESSION_B §3.5.1) whose create blob
starts with type byte 0x18: the same client class as a player character (S2C §8.2.1: factory case 0x18,
constructor cshell+0x206db0, method table VA 0x374efea4). The create slot +0x10 (cshell+0x203c70) builds a local
record, stores the engine object handle in record +0x04, reads the record with cshell+0x2b6aa0 and calls the init
slot +0x0c (cshell+0x205f40). The init copies the record into the object member at object +0x38
(cshell+0x202650), so **object offset = record offset + 0x38** throughout this section.

### 1.2 Record layout and the NPC tail

The fixed part is the 572-bit record of S2C §8.2.1 (unchanged; widths DISASM cshell+0x2b6ac9..0x2b6c79, all
re-read for this spec). The two leading one-bit fields decide the path:

| bit | record | object | meaning (ours) |
|---|---|---|---|
| 1st | +0x08 | +0x40 | `roster_bound`: the character belongs to a roster player |
| 2nd | +0x0c | +0x44 | `has_tail`: the NPC tail follows at the end of the record |

The tail is read only when `has_tail` is non-zero, after the infected bit (DISASM cshell+0x2b6c79..0x2b6cda):

| # | width | record | object | our name | client use (sections below) |
|---|---|---|---|---|---|
| T1 | u8 | +0x28 | +0x60 | `npc_rank` | rank-icon index of the marker entry (1.4) |
| T2 | u8 | +0x98 | +0xd0 | `npc_team` | team of the marker, radar and map entries (1.4) |
| T3 | u8 | +0xa0 | +0xd8 | `npc_kind` | icon kind, infected flag, health-bar visibility (1.3) |
| T4 | u32 | +0x9c | +0xd4 | `npc_health` | f32 bit pattern; health fraction at create (1.5) |
| T5 | zstr8, at most 257 bytes (reader limit 0x101) | +0x7c | +0xb4 | `npc_caption` | marker caption (1.4) |

Tail size: 8 + 8 + 8 + 32 bits plus the string; the record with tail is `572 + 56 + 8 x (len + 1)` bits (the
string reader's terminator rule is the one of S2C §1). Grade: PROVEN (field order, targets), DISASM (widths).

**Path selection (PROVEN cshell+0x205f40, cshell+0x1a0470):** the roster branch runs when object +0x40 is
non-zero **and** the connection check cshell+0x1a0470 passes (connection object VA 0x3759e22c exists and its
state at +0x04 is neither 4 nor 5; PLAUSIBLE: true in every network session). Otherwise, when object +0x44 is
non-zero, the NPC branch runs. So an AI character is sent with `roster_bound` 0 and `has_tail` 1. A record with
both bits 0 (or with `roster_bound` 1 in a session) gets no NPC branch. Both branches end with the common tail of
the init (box and offset to member +0x544, a per-object array sized by a ROM table count, and cshell+0x205ce0 when
either bit is set).

Init writes for every character, before the branch (PROVEN): object +0x5ae := low 16 bits of record +0x70,
+0x5b0 := low 16 bits of record +0x74, infected flag +0x5bc := record +0xa4.

### 1.3 The NPC branch (PROVEN, DISASM where noted)

In this order (cshell+0x205f40, DISASM cshell+0x206054..0x20616a):

1. `npc_caption` is converted to a wide string with the ANSI code page (cshell+0x20e30: plain `MultiByteToWideChar`
   with code page 0; **no table lookup**: the name on the wire is the text shown).
2. Marker entry: `hud_marker` add (cshell+0x8a760) with (engine object, `npc_team`, `npc_rank`, name, 0, this
   object). See 1.4.
3. Health value: object +0x5ae := `trunc(npc_health_as_f32 x 100.0)` as a 16-bit value. DISASM: `fld dword
   [esi+0xd4]`, `fmul dword [VA 0x374d08d8]` (the PE-DATA f32 100.0, read from the user's file), call
   cshell+0x3a5f00. cshell+0x3a5f00 is the compiler's float-to-integer helper that rounds with `fistp` and then
   corrects the result toward zero (DISASM cshell+0x3a5f00..0x3a5f74), so the conversion **truncates** (C cast
   semantics). The 16-bit store overwrites the value copied from record +0x70.
4. Kind (`npc_kind`, object +0xd8):

   | `npc_kind` | radar entry kind | overview-map entry kind | other effect |
   |---|---|---|---|
   | 2 | 8 | 3 | none |
   | 4 | 6 | 1 | infected flag +0x5bc := 1; when this object is the own view object (never for an AI) the infected view helper cshell+0x26c070(1) |
   | any other | 6 | 1 | none |

   The kind is also read **every frame** by the marker update (1.5): only kinds 1 and 2 show the health bar.
5. Overview map add `hud_overview_map` cshell+0xc8030(object, object, name, `npc_team`, 0, 0, map kind), then
   cshell+0xc7cc0(object, 0) (the call that 0x6d makes with 1 to grey a dead player out, S2C §3.3; so 0 =
   PLAUSIBLY "alive").
6. Radar add `hud_radar` cshell+0xb8870(object, object, `npc_team`, radar kind).

Meaning of the kinds: PLAUSIBLE 2 = boss (its own radar and map icon kinds, and the co-op HUD layout has boss
icons, GM-MODES §6.2); 4 = infected look (the flag selects the infected variant of two character event handlers,
cshell+0x204c50 and cshell+0x204f60 choose cshell+0x204090 instead of cshell+0x2043e0; their effect is UNPROVEN);
1 = an ordinary NPC that shows a health bar; 0 = an NPC without a health bar. Note that in the NPC branch the
infected flag is set but cshell+0x201e40 (which the roster branch calls) is not, which only matters for the own
view object.

### 1.4 HUD entries of an AI: marker, name, rank icon (PROVEN)

`hud_marker` add (cshell+0x8a760):

- If an entry for the same engine object already exists (entry +0x34), only its name, flag (+0x30) and team
  (+0x28) are replaced; nothing else is created.
- **If the name is empty (`wcslen` = 0) no entry is created at all**: no caption and no health bar. The radar and
  map entries are still added (1.3 steps 5-6).
- Otherwise the entry gets: the engine object (+0x08), team (+0x28), `npc_rank` (+0x2c), the character object's
  16-bit health value (+0x38, through the class slot +0x74, see 1.5), the name (+0x3c), a caption element
  (cshell+0x88da0), two rank-icon elements (cshell+0x88a40 and cshell+0x88bf0) and the health-bar element
  (cshell+0x878b0).
- **`npc_rank` is a rank index**: both icon builders look it up in the ROM level table (singleton from
  cshell+0x269520, list of small-icon names at +0x15f0 filled by the level loader cshell+0x268810 from the
  `SmallIcon<n>` keys of the rank rows; the index goes through the level-to-icon map cshell+0x267dc0, out-of-range
  indices map to 0) and build two textures from that name with the suffixes the builders append (an own-team and
  an other-team variant, chosen by the marker's own team +0x2c and the entry team being 1 or 2). PROVEN for the
  table path; that it shows a rank emblem next to the name is PLAUSIBLE (the same lookup serves player markers).
- The health-bar element (cshell+0x878b0) takes its textures, rectangles, offset and alpha from the
  `[CooperativeMode]` section of `ATTRIBUTES\LAYOUT.TXT` (keys `NPC_HPBarBackTex`, `NPC_HPBarBackPos`,
  `NPC_HPBarBackRect`, `NPC_HPBarOffset`, `NPC_HPBarTex`, `NPC_HPBarRect`, `NPC_HPBarAlphaColor`); its maximum is 100
  (element +0x198, set by its constructor cshell+0x6d970).

Draw rule (cshell+0x8a420): an entry is drawn while its caption and icon elements exist and its screen position is
valid; the health-bar element is drawn only when `mode_class` = 5 **and** the entry team differs from the marker's
own team (+0x2c). So AI enemies need a team value different from the players' team (GM-MODES §6.2, unchanged).

- **What a 2009 client shows above an ordinary AI (feat-fireteam-client3):** exactly what the create's caption
  allows (above): with an empty caption nothing (no caption, no rank icon, no bar); with any text the text, the
  `npc_rank` icon and, in class 5 for another team, the bar. The client has no display-name lookup of its own for an
  AI: it loads the `[AIModel<n>]` key `AIName` into its model table (3.3) but no use of it was found, and the values of
  that key are internal row identifiers (OBSERVED: ROM, equal to the row's own `Name` on 11 of the 12 rows). The only
  display texts for AI in the ROM's co-op data are the GMS name table's (3.1: a boss name, empty trigger-boss and extra
  names, goal-set prefixes); which text, if any, a 2009 server sent for an ordinary AI is not known (no capture).
  DeCombat sends a caption for the boss only (DSV-695).

Radar and overview map: both are keyed by the engine object; a second add for the same object updates team and
kind (cshell+0xb8870 when the key exists: entry +0x114 team, +0x04 kind, +0x128 the second object argument).

### 1.5 The health value and its update (PROVEN, DISASM)

- **Reader found:** class slot +0x74 (method table VA 0x374efea4 + 0x74 = cshell+0x206d30) returns the 16-bit
  value at object +0x5ae; slot +0x78 (cshell+0x206d40) returns +0x5b0 (DISASM, both two-instruction getters).
- Every frame the marker update (cshell+0x8b2e0, DISASM cshell+0x8b536..0x8b58b) finds the character object of
  each entry by its engine object (cshell+0x2046f0 over the character list VA 0x3759c424..0x3759c428), reads slot
  +0x74 into entry +0x38 and calls the bar setter cshell+0x6d800 with it; then it sets the bar's draw flag (bar
  slot +0x9c = cshell+0x18630, stores element +0x3c) to **1 when object +0xd8 is 1 or 2, else 0**. The bar's draw
  method (cshell+0x6d350) draws nothing while +0x3c is 0.
- Bar setter cshell+0x6d800 (DISASM cshell+0x6d8d9..0x6d8fa): acts only when the value changed; the filled
  width is `trunc(bar_width x value / 100)` for a value above 0 and empty for 0 or below; each change starts a short
  flash (element +0x19c, tick stamp +0x1a0).
- So **object +0x5ae is the health percent 0..100 of the NPC health bar** (PROVEN by the chain create -> +0x5ae ->
  slot +0x74 -> bar setter -> width). The create sends it as a fraction (T4, f32 1.0 = full); the update is shell
  0xa6 type 0x18 sub 0x24:

  `0xa6 [note_kind:u8 = 0x18][obj:objref16][sub:u8 = 0x24][fraction:u32 = f32 bits]`

  Handler cshell+0x206260 case 0x24 (DISASM cshell+0x206548..0x206569): only when object +0x44 (`has_tail`) is
  non-zero; reads 32 bits, loads them as f32, multiplies by the same 100.0 and stores the truncated value at +0x5ae.
  For an object without the tail the four bytes are **not read** (the sub-id is consumed, the rest of the message
  is left), so a server must send sub 0x24 only to NPC objects. Sub-id dispatch: byte table VA 0x373065cc indexed
  by `sub - 7`, sub 0x24 -> case 12 (DISASM, table bytes read from the user's file).
- Truncation trap: `0.29` as f32 times 100 gives 28.99... and shows 28. A server should send `(percent + 0.5) /
  100` or exact binary fractions (proposed FT-W1, section 4.3).
- Record refresh (0xa6 sub 0x11) re-reads the whole record into member +0x38 through the record class slot +0x08
  (record method table VA 0x374efcb8, slot +0x08 = cshell+0x2b6aa0; DISASM table read) **without** re-running the
  init: a refreshed `npc_kind` changes the bar visibility at once (read every frame), but `npc_health`, the name,
  team, rank and the radar / map icon kinds do **not** reach the HUD. Use sub 0x24 for health; the HUD entries
  keep what the create set. PROVEN (control flow).
- **Consequence for reuse** (gap G-3 of dserver-fireteam, folded by spec-fold-8): after the create a server can still change the kind byte (through sub 0x11, PROVEN above)
  and the health (sub 0x24); the caption, team, rank and icon kinds are fixed at the create, so a hidden-and-reused AI object (FT-R1, 1.7) keeps its first caption. Slice 1
  of `dc-dserver` keeps a slot's first caption and kind (FT-S3, `DC_DEFAULTS.md` dserver-fireteam rows, PENDING).

### 1.6 Other 0xa6 type 0x18 sub-ids that matter for an NPC (PROVEN cshell+0x206260)

| sub | NPC effect |
|---|---|
| 0x1b `[box:vec96][offset:vec96]` | box and offset to member +0x544, as for players (S2C §8.3) |
| 0x1d (no body) | clears the infected flag +0x5bc and runs two resets (cshell+0x202ed0, cshell+0x205df0(0)); the roster-only part is skipped for an NPC. PLAUSIBLE "cure" for a kind-4 NPC |
| 0x1e, 0x1f, 0x25 | roster-only (they test +0x40 and the connection check); no effect on an NPC |
| 0x24 | health percent (1.5) |
| 0x11 | record refresh (1.5) |

The S2C §8.3 table lists 0x1d and 0x22 as "nothing"; they read nothing but do act (0x1d as above, 0x22 sets object
+0x540 := 1, meaning UNPROVEN). Correction C-FT-1 (section 5.2).

### 1.7 Removal and death of an AI

- **No death message exists for an AI.** 0x67 is the own player's state; 0x6d addresses roster ids (u8 `victim`,
  `killer`) and skips unknown ones (GM-MODES §6.2); and in class 5 the kill-feed add (cshell+0x9d4a0, called by
  the 0x6d case of cshell+0x2c430) returns at once (PROVEN: first test `mode_class == 5`), so co-op has no kill
  feed rows at all. A death of an AI is therefore shown only by what the object stream carries (animation, then
  removal or hiding). PLAUSIBLE.
- **The client removes marker, radar and overview-map entries only in the 0x6c handler** (cshell+0x2c430 case
  0x6c calls cshell+0xb8540, 0xc7c70, 0x8aa00, 0x89ea0 for a known pid) and the marker entry also in the 0x65
  case (cshell+0x8aa00 for a known record). The character teardown (cshell+0x206ac0, from the destructor
  cshell+0x206f50) removes the object from the character list but calls none of the HUD removers (PROVEN: the only
  callers of cshell+0xb8540, 0xc7c70, 0xae010, 0x8aa00 and 0x89ea0 are cshell+0x2c430 and themselves). An AI
  has no pid, so after a kind-3 removal of an AI object its HUD entries stay, holding a handle of a deleted engine
  object; the marker code then queries the engine with that handle every frame (cshell+0x89310 -> engine client
  slot +0xa0). What the client does with a stale handle (skips, draws at a stale point, or faults) is UNPROVEN
  (V-FT-6). Until V-FT-6 is answered a server should not remove AI objects during a match but hide and reuse them
  (proposed FT-R1, section 4.3).
- **What "hidden" means for a character object** (gap G-4, folded by spec-fold-8) is open: the pre-spawn flag words 0x2802 and the spawned 0x3803 differ in 0x0001 / 0x1000,
  whose meanings are UNPROVEN (SESSION_B §3.5: PLAUSIBLE "visible" / "in play"), and whether the NPC marker, radar and map entries keep drawing for a hidden AI was not traced
  (V-FT-6). Slice 1 hides with the pre-spawn flag words, a snapped park position and no stream entries (FT-R1).
- The 0x99 level exit and the world unload end the match HUD; whether they clear these lists is not traced
  (UNPROVEN).

### 1.8 Animation, model, weapon, hits

- **Animation:** the type 0x18 class neither creates nor reads animation trackers; trackers travel in the
  engine's animation block of the create and in the object stream (SESSION_B §3.5.1, §4.3), exactly as for remote
  players. PROVEN negative for the class code read here (init, create, 0xa6 handler); PLAUSIBLE overall.
- **AI bodies and clips (OBSERVED: ROM, `dc-model`):** the 12 `[AIModel<n>]` rows of `ATTRIBUTES\MODELBUTES.TXT`
  name body models of which 9 have 53 nodes, socket 2 with the player weapon-socket key `c969c8aa86333373/9`, and the
  same single child clip model as the player bodies (`e3b947ced3e66980/27`, 1,130 clips, holding the stand and walk
  clip keys of SESSION_B §3.5.1). For these 9 rows the player 3-tracker layout and clip indices apply unchanged. Three
  rows differ: one body with 45 nodes, no sockets and its own child model of 27 clips (without the player stand clip
  of tracker 1); two bodies with 43 and 71 nodes whose child models have 102 and 148 clips, no blend sets, none of
  the player stand / walk keys and another key at socket index 2 (`63ad83c0cd2ff3bf/5`, `a39e9d9816a99fc0/4`). For
  these a server must take clip indices from that body's own child model and cannot assume socket 2 is a hand.
  Added 2026-12-07 (OBSERVED: ROM rig read, `coop_infected_rom` kinds test): those two body files themselves name the
  upper- and lower-body weight sets at the player's indices (0 and 1), so the player's three-tracker form has its
  weight sets there; the "no blend sets" above is their child models'. Their rows also name a special death clip
  (`UseSpecialDeathAni`), a key the player child holds too. Which own clips a 2009 server streamed for them is not
  known (V-FT-14, DSV-692).
- **Model block:** the client renders what the create's model block names (SESSION_B §3.4, §3.5.1). The AI rows
  carry `ModelFile`, `Skin0`, `Skin1`, `RenderStyle0`, `RenderStyle1`, `AttachFace` and `AIFace` (an `[AIFace<n>]`
  row with its own model); the server builds the block from them and announces the files first (as for players).
  PLAUSIBLE; layout PROVEN for players only (REFERENCE-CONFIRMED, tdm2).
- **Record byte +0x14 and the model table (PROVEN cshell+0x1e4760, cshell+0x1e0d80):** the client's model table
  holds the `[Model<n>]` rows, then the `[AIModel<n>]` rows, then the `[Overidable_Model<n>]` rows (record size 0x49c;
  counts: plain at table +0x15ac, plain + AI at +0x15b4, override rows at +0x15b8). The skeleton lookup applied to
  record +0x14 answers only for plain rows (index below +0x15ac) and 0xff otherwise. No other client use of +0x14 was
  found. A server can send 0 (as the reference stack does for players); whether an AI should send `plain + ai_row` is
  UNPROVEN and has no visible effect found (V-FT-4).
- **Weapon:** the held weapon of a player is a separate kind-1 model object attached at socket 2 with no client
  class of its own (SESSION_B §3.5.1). The same form works for an AI only on bodies with a hand socket at index 2
  (the 9 rows above). PLAUSIBLE. Six `[Weapon<n>]` rows of `ATTRIBUTES\WEAPONS.TXT` carry the AI burst keys
  (`AIMinBurstShots`, `AIMaxBurstShots`, `AIMinBurstInterval`, `AIMaxBurstInterval`, `AIAnimatesReloads`; OBSERVED:
  ROM); the client does not read those keys (section 3.3). AI shots are shown with the type 0x06 shot effect with
  `shooter` = the AI's character object (S2C §8.2); that the client accepts a non-roster shooter is UNPROVEN
  (V-FT-8). Gap G-11 (folded by spec-fold-8): slice 1 sends the shot effect for every AI shot; in its live rounds 1-2 `dc-botclient` parsed them without an error
  (OBSERVED, our own client only), which does not answer V-FT-8.
- **Death of an AI** (gap G-5, folded by spec-fold-8): no death clip or death animation is named for an AI, and the client has no AI death message (1.7), so a dead AI is
  shown only by what the stream carries. The form the reference stack used for a dead **player** (a type 0x26 corpse object and the death clip on the character's stream,
  SESSION_B §3.5.5, §4.3) is the nearest model; whether it suits an AI is open. Slice 1: the body stands still for `corpse_ms`, then hides (FT-4 / FT-S5).
- **Damage to players:** 0x74 carries no attacker id (S2C §4.3), so damage from an AI uses it unchanged.
- **Hits on an AI:** the client reports object hits with `hit_obj` in 0x82 (C2S §4.1.1). That its trace hits an
  NPC character object with the player flag set (0x3803 after the spawn) is PLAUSIBLE (engine-level, the class is
  the same) and UNPROVEN (V-FT-7).

### 1.9 The AI create in one line (what a server sends; proposed FT-C1)

Kind-1 character object as for a remote player (SESSION_B §3.5, §3.5.1: model block from the AI row, three
trackers for the 9 player-skeleton rows, flags, attachment of the weapon child), with the type 0x18 record:
`roster_bound` 0, `has_tail` 1, the fixed fields as for a player except `infected` 0, and the tail `npc_rank`,
`npc_team` (different from the players' team, GM-MODES GMD-15 (proposed)), `npc_kind` 1 (or 2 for a boss; 0 only for
an NPC that should have no bar), `npc_health` = f32 1.0, `npc_caption` non-empty if the NPC shall have a caption and a
bar. No 0x6b roster record for an AI. Then 0xa6 sub 0x1b as for players, sub 0x24 after each damage.

## 2. Co-op room and round messages (mode class 5)

### 2.1 Mode class and room settings

| message | class 5 specifics | grade |
|---|---|---|
| 0x9e `GS_GAME_ENDPOINT` `[mode_class:u8 = 5][host][port]` | must come before every message whose layout depends on the class (0x7d, 0x45, 0x46, 0x65; S2C §5.1, §10); the ROM row is `[Mode2]` of `ATTRIBUTES\GAMEROOM.TXT` with `GameType` 5 and key `COOP` (OBSERVED: ROM) | PROVEN (S2C) |
| 0x7d `GS_MATCH_SETTINGS` | layout as in S2C §3.2 (no class-5 condition in the layout). In every class `goal` goes to the co-op panel cshell+0x76df0, which formats the `[CooperativeMode]` layout key `ModeImgTex` with `goal` as its one integer and loads that picture (PROVEN). The `COOP` row's goal range is 0..2 (OBSERVED: ROM, keys `GoalMin` / `GoalMax`), so in class 5 `goal` selects one of three mode pictures: PLAUSIBLY the difficulty | PROVEN (use), PLAUSIBLE (difficulty) |
| 0x45 `GS_MATCH_BEGIN` | the intro carries `mode_caption` (to `hud_coop_score`) and the class-5 tail `[x:u8][y:u8][z:bool1]`; `y` goes to `hud_health` cshell+0x96540 (an empty method in this build), `x` and `z` are read and unused (S2C §2.1.1) | PROVEN (S2C) |
| 0x6b roster record field 21 `m1:u8` | stored at record +0x1f8 (cshell+0x2a950), the **same field as 0xd7 sub 2 `b`** (S2C §3.2.1). So the initial respawn count can travel in the player's own 0x6b | PROVEN |

Default map of a co-op room (gap G-9, folded by spec-fold-8; OBSERVED in live round 1 of dserver-fireteam, `round1/dserver/*.log`: "no GMS of mode COOP names this world"):
the mode row's `DefaultMapID` for the co-op row names a map without a co-op GMS, so a new co-op room's default map has none. A server finds the GMS by the loaded world
(slice 1 does), not by the lobby's map; the lobby's default map for a new co-op room is a follow-up.

### 2.2 0xd7 `GS_COOP` sub-ids (re-read: cshell+0x2c430 case 0xd7, DISASM cshell+0x2d3a9..0x2d41a)

Layouts are those of S2C §3.5 (unchanged). Client effects in class 5:

| sub | layout | effect | grade |
|---|---|---|---|
| 1 | `[pid:u32][obj:objref16][x:u32][points:u32]` | record of `pid` +0x1f4 := `points`; for the own pid a floating popup (`hud_marker` cshell+0x8ad40) and the scoreboard value (cshell+0x91c90); `hud_coop_score` cshell+0x7ef20(`pid`, `points`) | PROVEN (S2C) |
| 2 | `[a:u8][b:u8]` | own record +0x1f8 := `b`; `local_player` cshell+0x5df50(`a`, `b`); `hud_multi_kill` reset cshell+0xa4c60; `hud_target_name` cshell+0xca6d0(`b - 1`) and cshell+0xca780(2) | DISASM (argument order) |
| 3 | `[pid:u32][x:u8][points:u32]` | as sub 1 without the record write | PROVEN (S2C) |
| 4 | `[running:bool1][secs:u32]` | round timer shown with `secs`, running or frozen | PROVEN (S2C) |
| 5 | none | `hud_multi_kill` reset | PROVEN (S2C) |

**Sub 2 is the respawn count:** cshell+0xca6d0 formats CRes string id **0x5a0** with the single integer `b - 1`
(DISASM cshell+0xca715..0xca72b: the value and 0x5a0 are pushed, the string loader cshell+0x1a0420 is called,
then the formatter) and shows it on `hud_target_name`; the string is a "respawns remaining" text with one integer
(read from the user's CRes.dll, not copied). In class 5 the target-name update cshell+0xcbea0 switches the element
to mode 1 (no count) when the stored `b - 1` is negative, else shows the count element. So `b` = the lives the
player has including the current one, and the text shows the respawns left after it.

**Correction (fireteam-hud, DISASM): the 2009 client never draws that count.** The text goes to the death
panel's control +0x94 (element method table VA 0x3d9d34), and cshell+0xca6d0 sets the text only when +0x94 is not
null; the panel's create cshell+0xc9830 makes +0x8c (the "no more respawns" picture), +0x90 (a bonus picture) and
+0xa0, but never +0x94, and its layout cshell+0xca9a0 reads the count's font, size, colour and place keys and drops
them. What 2009 shows: while the own state is 2 in class 5 the draw cshell+0xcbb00 (cshell+0xcbdd4..0xcbe1d, also
when the panel itself is skipped) draws +0x8c / +0x90; cshell+0xcbea0 selects mode 1 of cshell+0xca780 (the
"no more respawns" picture) when the stored `b - 1` is negative, else hides +0x8c and +0x90. So with `b` = 0 the
picture shows; with lives left nothing extra (DeCombat adds a count line, CLI-1964).

**Re-arm:** cshell+0x5df50 (PROVEN) acts only when the own player state (`local_player`+0x30) is 2, 3, 5 or 6
(the dead and observer states of S2C §4.1) **and** `a` equals the own record's +0x1f8 (just written as `b`, so
`a == b`): it starts the 7000 ms respawn wait (+0x44c tick, +0x450 = 7000, +0x454 = 1), shows the 7.0 s countdown of
`hud_mode_notice` and resets `hud_respawn_token` to state 0.

### 2.3 Respawn rule for humans in class 5 (DISASM cshell+0x60ac0..0x60bcc)

When the own player dies (the death branch of the per-frame state machine at `local_player`+0x428, entered after
server 0x67 state 2, C2S §3.3), the client arms its wait by class. For class 5 it takes the own roster record
(cshell+0x2aca0); if there is none, or its +0x1f8 is 0 (unsigned compare), **no wait is armed and no respawn
request is ever sent**; otherwise 7000 ms (0x1b58) as in classes 1, 4, 6, 7, 8. After the wait the request is
`UP_RESPAWN_REQUEST` 0x89 (cshell+0x61e40, GM-MODES §4.2).

Consequences for a server (proposed FT-L1): the value at the moment the client processes 0x67 state 2 decides.
Send the count before the death message: 0x6b `m1` (at join) or 0xd7 sub 2 `[n][n]` with `n` = the lives left
counting the current one; on a death send `[n-1][n-1]` **before** 0x67 state 2. With `n - 1` = 0 the client stays
dead (observer) for the rest of the round; a later sub 2 `[k][k]` with `k > 0` while the player is dead re-arms the
wait (2.2), which is how a server can give a life back. That `LifeCount` / `MaxLifeCount` of the GMS rows (3.1) are
the intended source of `n` is PLAUSIBLE (names only).

### 2.4 Mission, wave and round HUD (class 5)

| message | what the client shows | grade |
|---|---|---|
| 0xc9 `GS_COOP_MISSION` sub 1 | goal list, mission timer, respawn-token HUD reset; its trailing `[a:u8][b:u8]` go to the scoreboard cshell+0x92140: +0x11c := `a`, +0x114 := `b` (the fields that 0x7d fills with `round_no` and `goal`, S2C §3.2); in class 5 with `a` > 0 six scoreboard elements are switched on and redrawn. PLAUSIBLE: `a` = the current stage or wave number, `b` = the goal (difficulty) | PROVEN (stores, condition), PLAUSIBLE (meaning) |
| 0xc9 sub 2 / 3 | banner text for `secs` / text note, each with the mode sound (S2C §6.2) | PROVEN (S2C) |
| 0xc9 sub 4, 0xd7 sub 4 | mission timer / round timer start and stop | PROVEN (S2C) |
| 0xc9 sub 5 | goal add, remove, state | PROVEN (S2C) |
| 0xc9 sub 6 | pickup note with one of three pickup sounds | PROVEN (S2C) |
| 0xc9 sub 8 `[a:i8][b:u8]` | scoreboard values; `a` != 0 also a multi-kill note | PROVEN (S2C) |
| 0x44 `GS_ROUND_BEGIN` | not class-specific; a co-op server may use it per wave (resets timer and kill feed) | PLAUSIBLE |

The client has no wave object: a wave exists for the client only as a goal list (0xc9 sub 1 / 5), the stage number
(0xc9 sub 1 `a`), texts (0xc9 sub 2 / 3) and timers (PROVEN negative for the handlers listed; GM-MODES §6.2).
Mission captions with a speaker exist in the co-op HUD layout (keys starting `CoopMissionCaption`, cshell+0x7f290);
which message drives them was not traced (UNPROVEN, V-FT-12).
Goal labels (gap G-6, folded by spec-fold-8): whether the difficulty row's `MissionList<k>` values are texts, CRes ids or picture paths is open (OBSERVED: ROM, value kinds
only: some look like paths, some like plain text). Slice 1 sends no goals and the wave number in 0xc9 sub 1 `a` (FT-S7).

### 2.5 0xdb and 0xd4 in co-op

- 0xdb `GS_RESPAWN_TOKEN` drives `hud_respawn_token` (S2C §3.5, C2S §7.6). Its element states (cshell+0xba5b0)
  carry layout key stems that read, in our words: 1 asking to use, 2 purchase, 3 cancel, 4 respawning, 5 cannot use,
  6 **everyone died**. Server sub 3 sets state 6; the client answers with C2S 0xdb sub 5 when the player presses the
  use key in state 1 or 6 with a token. PLAUSIBLE: the co-op "all players dead, use a respawn token?" prompt.
  DeCombat has no token rule (DC-C2S-9 (proposed): refuse); a co-op server that never sends 0xdb loses nothing
  visible (PLAUSIBLE).
- 0xd4 `GS_RESPAWN_TIMER` is not class-5 specific (S2C §7.1); not needed.

### 2.6 Result screen for co-op (PROVEN cshell+0x4a608.., DISASM cshell+0x4a72e..0x4a8a0)

0x46 in class 5 reads `[stage:u8][c1..c6:u32]` and for `stage` 2 the name list, title, text and panel time (S2C
§2.1.2, layout unchanged). Re-read details:

- `stage` selects the result banner of `hud_coop_result` through cshell+0x76ee0: 2 -> banner 0, 3 or 4 ->
  banner 1, 5 -> banner 2; other values leave the previous banner. The banners are loaded in that order from the
  `[CooperativeMode]` keys `Result_Complete_Tex`, `Result_Failed_Tex`, `Result_TimeOut_Tex` (cshell+0x77400). So
  `stage` 2 = mission complete, 3 / 4 = failed, 5 = timed out (PROVEN by key order; values 0 / 1 UNPROVEN).
- The six values go to panel fields through seven one-line setters (cshell+0x76ab0 -> +0xf8, 0x76a50 -> +0xe0,
  0x76a60 -> +0xe8, 0x76aa0 -> +0xf4, 0x76a90 -> +0xec, 0x76a70 -> +0xf0, and cshell+0x76a80 -> +0xe4 with
  `c1 - c5 - c4`), and the panel counts them up (cshell+0x79350..0x796a3). The panel's labels are the layout keys
  of kills, mission score, survival score (with a remaining-life multiplier picture), time score (minutes and
  seconds) and total. **Which field fills which row (DISASM cshell+0x791e0, the panel's update, and the digit
  setters cshell+0x783d0..0x78c70):** +0xe0 the kills row (3 digits), +0xe4 the mission score row, +0xe8 the one-digit
  multiplier after the "x", +0xec the survival score row, +0xf0 the time in **milliseconds** (shown as minutes and
  seconds after / 1000), +0xf4 the time score row, +0xf8 the total row (8 digits each, leading zeros hidden). So
  `c1` = total, `c2` = kills, `c3` = lives multiplier, `c4` = time score, `c5` = survival score, `c6` = mission time
  in ms, mission score = `c1 - c5 - c4` (V-FT-11 now DISASM; a capture would still confirm the look).
- Timing (DISASM): class 5 arms the panel with cshell+0x76db0(1, `panel_ms`) (cshell+0x4a9bb); the update opens it
  once `panel_ms` passed (cshell+0x76bb0(1): the banner). From the opening, after the layout's first time the mode
  picture; then one layout step each: kills + mission score, multiplier + survival, time + time score, total; one
  more step: the names (banner 0 only). Values count up over the step less 50 ms (cshell+0x79350..0x796a3).
- Closing (DISASM): 0x48 calls cshell+0x76db0(0, 0) (cshell+0x4ab30..0x4ab38) and so cshell+0x76bb0(0), which hides
  every part; 0x44 and 0x45 do the same (S2C §2.1.1). A server must send 0x48 only after the last row it wants seen.
  No other code reads the panel's state (its global is referenced only by cshell+0x45c30 and cshell+0x49a40): the
  rest of the HUD is not hidden while it is up.
- 0x65 in class 5 adds `[c1:u32][n:u32] n x [bool1] [c2:u32][c3:u32][c4:u32]` to the record (S2C §3.4). The meaning of the `n x bool1` flags is unknown (gap G-8, no
  evidence); slice 1 sends `n` = 0. What the client shows of `c1` / `c3` / `c4` and what a server sends in them: 2.6.1.
- `win_team` of 0x46 in class 5 (gap G-7): the class-5 branch does not use it for a banner (S2C §2.1.2) and no effect of its value inside the 0x46 handler was found (its use: the result screen's mark, 2.6.4); slice 1 sent 1 on
  success, 2 otherwise (FT-S8); since DSV-694 the stage code (the result screen's mark, 2.6.4).
- The final match result screen (screen 7, cshell+0x1326b0 / 0x130220) has a class-5 variant (a completion mark
  picture and CRes string 0x1896 when the co-op data flags completion). Its co-op window, title and rows: 2.6.1; its
  mark (complete, failed or timed out): 2.6.4.

### 2.6.1 The result screen's co-op window (feat-fireteam-client2; PROVEN where cited as C, DISASM where noted)

- **Window and list (PROVEN cshell+0x132b80):** in class 5 the result page's window 0 (the two team lists) is hidden
  and window 1 shown; the one list is window 1 control 0xb (stored at screen +0x1294); window 1 control 1 takes the
  picture whose path the client shell holds at +0x16e61.
- **The title picture is the 0x45 mode caption (PROVEN cshell+0x49a40, cshell+0x47120, cshell+0x7b370):** the 0x45
  intro's `mode_caption` (read for classes 5, 6, 9, 11; S2C §2.1.1 row a) is copied to +0x16e61 (260 bytes) and, in
  class 5, drawn as a picture by `hud_coop_score` at the `[CooperativeMode]` keys `OperationNamePos` /
  `OperationNameRect`. Nothing else writes +0x16e61 (the shell's reset clears it, cshell+0x41820). So the title of
  the co-op result window is whatever picture the server named in its last 0x45; an empty caption leaves an empty
  picture. Which ROM value a 2009 server sent is not shown (no capture); the co-op GMS objective rows carry a
  `MapName` value naming a co-op score-board operation picture (OBSERVED: ROM, value kind only), the natural
  candidate (PLAUSIBLE; DeCombat's choice is DSV-685).
- **Where the in-match picture lives (feat-fireteam-client3):** cshell+0x7b370 makes the picture once (kept at
  object +0x88; a later 0x45 only reloads its texture) and adds it to the container at object +0x80 (EVIDENCE
  cshell+0x7b370). The same container receives the `[CooperativeMode]` `ScoreBoardBackTex` picture and the board's
  row parts (EVIDENCE cshell+0x7d0d0, cshell+0x7ae70; its teardown cshell+0x7e730), and the row texts use the
  `Player_*Pos` keys (EVIDENCE cshell+0x7b910). That these functions share one object is PLAUSIBLE (adjacent
  functions, the same +0x80 / +0x88 fields; their `this` is not shown in the C). So the operation name is a part of
  the co-op score board, not of the always-on HUD; when that board is on screen was not traced. DeCombat's client has
  no class-5 score board yet (no `ScoreBoardBackTex` use), which is why the picture is never drawn in a match; the
  next step is that board, not a HUD element.
- **Rows (PROVEN cshell+0x137720, cshell+0x134b80):** the rows are filled from the live roster records at the focus;
  team 1 goes to the list at +0x1294 (team 2 to +0x1298, which class 5 does not set up). Each row is built by
  cshell+0x130220, which marks the row as a co-op row when the class is 5 (row +0x170; DISASM cshell+0x13161b reads
  it) and then takes the co-op bar texture / rectangle keys for the own row. The sort (cshell+0x135dd0) is record
  +0x68 greater, +0x6c greater, **+0x1f4 greater**, kills greater, deaths smaller, experience gain greater.
- **The four co-op columns (DISASM cshell+0x1315c0, C cshell+0x130220, cshell+0x137720):** besides the name, kills,
  deaths and mission (`v64`) texts of every row, the row has four more text controls (+0x138, +0x13c, +0x140,
  +0x144), placed at the co-op offset keys of the result section in this order: total combo, kill record, lifetime
  record, total score. Their values: +0x138 `%d` of record +0x208, +0x13c `%d` of record +0x200, +0x140 the record
  +0x1fc milliseconds as hours : minutes : seconds in two digits each (a dashed form below 1), +0x144 `%d` of record
  +0x1f4. The co-op row reads its other offsets (bar, level icon, name, clan, kills, deaths, mission, experience,
  level-up, flag, clan mark) from co-op keys too, except the place number (the plain key).
- **Writers of those record fields (PROVEN cshell+0x2c430 at cshell+0x2e388..0x2e495, S2C §3.2.1 row 21, §3.5):** +0x208 only the
  0x65 co-op block `c1`; +0x200 only the 0x6b field 21 `m4:u16`; +0x1fc the 0x6b `m3` and the 0x65 `c4`; +0x1f4 the
  0x6b `m2`, 0xd7 sub 1 `points` and the 0x65 `c3`. The 0x65 co-op block is read only in class 5 (the `n` flags
  between `c1` and `c2` are read and dropped). So a server fills the columns with 0x65 `c1` = total combo, `c4` =
  longest lifetime in ms, `c3` = total score, and 0x6b `m4` = kill score (`m3` / `m2` as the same values). The
  header texts of the page name the columns (OBSERVED: the result page drawn from the user's ROM).

### 2.6.2 What the client does during a cut scene (feat-fireteam-client2; PROVEN where cited as C, DISASM where noted)

A co-op cut scene reaches the client as a live world camera (UDP_SESSION_2009_B §3.3; the client side is CLI-240 /
CLI-610). What the 2009 client changes while that camera is live:

- **The view and the weapon (PROVEN cshell+0x1f50b0):** the camera's kind byte sets the letterbox flag of the
  interface (global +0x532c := byte == 1), the camera's field of view is applied, and the first time (+0x8c clear)
  the view state is switched (cshell+0x1f3590 with 1, cshell+0x22d260 over the elements of the object at +0x18, the
  model LOD offset console line); +0x8c is then set so this runs once per shot. The weapon being hidden during the
  shot is CLI-240's reading of the same function.
- **The letterbox, then the HUD (PROVEN cshell+0x1b7320, cshell+0x1b6120):** the interface's frame draw calls the
  letterbox draw (cshell+0x1b6120: the bars fade in and out over two configured times, sized by
  `LetterBoxPercent`) and, after it, in the playing state, the HUD draw and the cursor / crosshair pass
  (cshell+0x1b5e40). Nothing on that path tests the letterbox flag or the camera, so **the HUD stays drawn, over
  the bars**, during a cut scene (the HUD's own elements were not each read for a camera test; none was found by
  a search of the flag's only reader). DeCombat's client already does this (CLI-1972).
- **Characters:** the 0xc9 sub 7 `[flag:bool1]` (cshell+0x31490 case 7 -> cshell+0x1f0c20) sets the local player's
  +0x268, which only the camera shot's smoothing branch reads (DISASM cshell+0x1f86bd, cshell+0x1f8972): it is a
  camera flag, not a character switch. No client path that hides the characters for a cut scene was found, so the
  `hidecharacter` statement's effect on a 2009 client stays unknown (DSV-582 stays: logged only).
- **Mission timer:** the 0xc9 sub 4 `[on:bool1][secs:f32]` (cshell+0x31490 case 4) starts the mission timer with
  `secs` or clears it. The world statement `cooptimer on|off` carries no seconds; which value a 2009 server put in
  `secs` is not shown, so the statement is still logged only (DSV-688).

### 2.6.3 How a light group is switched on a client (the blackout; feat-fireteam-client2)

- **No engine message (PROVEN UDP_SESSION_2009_B §2.4):** none of the engine's server-to-client ids (4..23) carries a
  light group; the render light groups' colours change only through the client engine.
- **The engine's switch is a client-interface call (PROVEN engine+0xfe7b0, engine+0x10bb80, engine+0x17afb0; DISASM
  engine+0xf6a90):** the client interface table filled by engine+0xfe7b0 has at +0x118 a function (engine+0xf6a90,
  no C) that passes `(group id, colour pointer)` to engine+0x10bb80, which walks the render world and its nested
  worlds and for each calls engine+0x17afb0: the light group whose id matches gets the three colour floats and the
  world's lightmap-dirty flag (+0xf1) is set, so the next frame rebuilds the lightmaps with the group's new colour
  (engine+0x17cd90 -> engine+0x17bd00 -> engine+0x17b6d0, RENDER_2009 §6.2). A colour of black switches the group's
  light off.
- **So the switch reaches the client as game data:** the client game code (CShell) makes that call when the server's
  game code tells it to. Which game message (a shell message or an object's special-effect message) carried a light
  group's state in 2009, and which CShell site calls the slot, was not found: a CShell call through the interface's
  +0x118 slot exists (DISASM cshell+0x1a0cee, in a function without C, three arguments pushed), but what feeds it
  is not traced. Until it is, no server message is proposed (DSV-683 stands; the client proposal is CLI-1973).

### 2.6.4 The result screen's co-op mark (feat-fireteam-client3; PROVEN where cited as C, DISASM where noted)

- **The pick (PROVEN cshell+0x1326b0):** the result screen's winner step, called at the screen's focus for every class
  except 6, 9 and 0xb (cshell+0x137dd0, with three values from a getter of the client shell's result holder; the
  third is stored at screen +0x12bc), has a class-5 branch: a switch over that value sets the mark picture of the
  co-op window: 2 the complete picture (and, when a flag of the session information is set, CRes string 0x1896 is
  formatted into the screen), 3 and 4 the failed picture, 5 the timed-out picture, **any other value the timed-out
  picture**; the screen's entry sound is 0xf (win) for 2 and 0x10 (lose) for 3, 4 and 5 when none is set yet. The
  three picture paths are pushed by the instructions at cshell+0x13274e, 0x1327b7 and 0x1327be (DISASM: `push imm32`
  of each path's address; instruction addresses, the function is in C). The team classes compare the value with the own team (equal: the win picture and sound,
  0: the draw picture, else the lose picture).
- **The mark is window 1 control 0** of the result page (OBSERVED: the page drawn from the user's ROM: the co-op
  window's control 0 is a 330 x 96 picture over the list, the layout giving it the complete picture), so a client that
  never runs the pick shows the complete picture after every mission (DeCombat before CLI-1975).
- **Where the value comes from is not traced:** the getter is a virtual call (shell slot +0xac, then slot +0x9c with
  three out-arguments). The 0x46 case of the message dispatcher (EVIDENCE cshell+0x49a40) does not store `win_team`
  in an object; it stores the next byte, `wins_team1` (GAME_MESSAGES_2009_S2C §2.1.2). DISASM: the three byte reads at
  cshell+0x4a685, 0x4a692 and 0x4a69f go to the stack bytes +0xd (`win_team`, cshell+0x4a688), +0xe
  (`wins_team1`, cshell+0x4a69b, written as `[esp+0x12]` while one push is on the stack) and a register
  (`wins_team2`, stored at +0x6c, cshell+0x4a70a). Byte +0xd is passed to the
  log call (cshell+0x4a6b3, `[esp+0x15]` with two pushes on the stack) and, on the branch of the classes other than 5,
  to cshell+0xc1a50 and cshell+0x7caf0 (cshell+0x4a9c4..0x4a9da); nothing else reads it. Byte +0xe is the one stored:
  in the shell object at +0x68 in every class (cshell+0x4a6f7..0x4a702), in the dispatcher's object at +0x9a78
  (cshell+0x4a983..0x4a98f) and, outside class 5, at +0x138 of another object (cshell+0x4a8f8..0x4a903). In the C
  the two bytes are both bytes of one stack variable `uStack_9b4`, which is why the C appears to store `win_team`
  (C line `*(DAT_37560cbc + 0x68) = uStack_9b4._2_1_` is byte +0xe). The value set 2 / 3 / 4 / 5 is the co-op block's `stage` set (2.6), so a 2009 server
  PLAUSIBLY sent the stage code as the winner value too. DeCombat's client takes the last 0x46 co-op `stage`
  (CLI-1975) and its server sends the stage code in `win_team` as well (DSV-694).

### 2.7 Class-5 switches found (index)

cshell+0x8a420 (NPC bar), 0x9d4a0 (no kill feed), 0xcbea0 (no-more-respawns picture; the count text is never created, 2.2), 0x96b30 (`hud_health` extra
elements), 0x7caf0 (the co-op score board's forced flag, 3.7), 0x1326b0 / 0x130220 (result screen), 0x5df50 and 0x60ac0 (respawn),
0x2c430 and 0x49a40 (message layouts), 0x81930 (a co-op caption element). Consistent with GM-MODES §3, re-found
by a search of both forms of the class field.

## 3. ROM data for a co-op server and what the client reads of it

Counts and key names are OBSERVED: ROM (printed by our crates from the user's files on 2026-10-25); no value is
copied. Section families are written `[Name<n>]`.

### 3.1 Co-op maps, GMS files and per-difficulty rows

- `ATTRIBUTES\GAMEROOM.TXT`: one mode row with `GameType` 5 (`[Mode2]`, key `COOP`, goal range 0..2); two map rows
  carry a `GMS_COOP` key: `[Map13]` and `[Map18]`. Their GMS entries in `GMS.rez` are `sha:ecd3bcab112036bf/18`
  (Map13) and `sha:67a4c5c13a338c34/21` (Map18); their worlds in `WORLDS.rez` (from the GMS `[MapInfo]` key `Map`) are
  `sha:f586d0806e7fcdfb/22` and `sha:224beb1d9e5a38c6/21`.
- Both GMS files: `[MapInfo]` (`Name`, `Comment`, `MaxPlayer`, `Map`), `[Mission0]` (`MissionMode`, `StartObject`,
  `StartTrigger`, `Controller`, two team weapon keys, two money keys), **three per-difficulty rows `[Object0..2]`**
  (33 keys each, among them `TimeLimit`, `LifeCount`, `MaxLifeCount`, `AIDamageFactor`, `ScoreFactor`,
  `MissionList<n>`, the map and radar picture keys starting `LargeMap` / `RadarMap`, team spawn / win / comment keys,
  `StartTrigger`, `EndTrigger`, `OffenceTeam`, `DefenceTeam`), `[ScoreTable]`, `[CooperativeModeScoreTable]`
  (11 damage and death score keys), `[CooperativeModeNPCNameTable]` (19 keys: `NPCNameBoss`, `NPCNameTriggerBoss<k>`,
  `NPCNameETC<k>`, `NPCGoalSetPrefix<k>`), `[CooperativeModeDialogMsg]` (32 keys `Msg<nnn>` / `Cap<nnn>`),
  `[MapExp]`, `[MapMoney]`.
- The Map18 file adds 20 `[AISpawnTable<n>]`, 3 `[AIHealthRateRoundTable<n>]` and 5 `[WeaponSpawn<n>]` sections;
  the Map13 file has none of them (its AI comes from world objects, 3.4).
- `[AISpawnTable<n>]` keys (gap G-2 of dserver-fireteam, folded by spec-fold-8; OBSERVED: ROM key names and counts): `Round`, `Spawner<k>` (spawner object names; all 400
  references resolve), `LimitMaxAliveNum`, `SpawnAIName<k>` (AI character object names, 80 / 80 resolve; not `[AIModel<n>]` rows and not attribute templates), `SpawnDelay<k>`,
  `SpawnNum<k>` (4 triples per row). Slice 1: one wave per row in `Round` order, spawned at the row's spawners.
- Three difficulty rows match the goal range 0..2 of the mode row, so PLAUSIBLY `goal` (0x7d) = row index.
- The NPC name table is **not** an index on the wire: the tail carries the caption text itself (1.3 step 1). A
  server that wants the ROM names reads them from this table and sends the text (PLAUSIBLE use of the table).
- `LifeCount` and `MaxLifeCount` of the difficulty row (gap G-10): FT-5 reads `LifeCount`; what `MaxLifeCount` caps is not shown (names only, UNPROVEN). Slice 1 uses
  `LifeCount` only.

### 3.2 AI tables in `ATTRIBUTES.rez` (section families with counts)

| file | families (count) |
|---|---|
| `AIBUTES.TXT` (67 sections) | `[Brain<n>]` 19, `[AttributeTemplate<n>]` 12, `[Stimulus<n>]` 22, `[DamageMask<n>]` 5, `[SenseMask<n>]` 2, single sections for senses, rules, reset timers, attraction, text ids and editor defaults |
| `AIGOALS.TXT` (148) | `[Goal<n>]` 53, `[GoalSet<n>]` 8, `[SmartObject<n>]` 87 |
| `AIVOICE.TXT` (18) | voice type, situation and per-kind voice sections |
| `RELATIONDATA.TXT` (15) | `[RelationSet<n>]` 5, `[RelationData<n>]` 5, `[RelationalObject<n>]` 4, one collective section |
| `COOPMISSIONS.TXT` (1) | one mission section |
| `MODELBUTES.TXT` | `[AIModel<n>]` 12 (26 keys each: `ModelFile`, `Skin0/1`, `RenderStyle0/1`, `Skeleton`, `AIName`, `AttachFace`, `AIFace`, armour and class-mark keys), `[AIFace<n>]` 9; also `[Model<n>]` 33, `[Overidable_Model<n>]` 40 |
| `WEAPONS.TXT` | `[Weapon<n>]` 297, of which 6 carry the AI burst keys (1.8) |

### 3.3 What the client reads (the mod surface)

PROVEN by the literal file list of the clean tree (every attribute path the client names: 29 files plus the screen
layout) and the readers cited:

| data | client reads it? | consequence for a server / mod |
|---|---|---|
| `AIBUTES`, `AIGOALS`, `AIVOICE`, `RELATIONDATA`, `COOPMISSIONS` | **no** (no path or section literal in the client) | server-only; a mod may change them freely |
| world objects other than lights (AI volumes, nodes, spawners, triggers) | **no**: the client scans the object list for light classes only (`FMT_DAT85.md`, engine+0xcea90) | server-only data, but the world file is shared with the client: a mod changes the server's view of the objects (overlay), not the file |
| the co-op GMS | **only to find the world**: the GMS loader cshell+0xe8aa0 parses the whole file (it names every key of 3.1), but its two callers (cshell+0x5a910, cshell+0x5bea0) use a stack-local instance, take the world and mission name and destroy it before returning | everything except `[MapInfo]` `Map` is server-only; the pictures and bounds the client draws come from the server in 0x45 (S2C §2.1.1) |
| `MODELBUTES` `[AIModel<n>]`, `[AIFace<n>]` | yes: loaded into the client model table (cshell+0x1e4760: `Skeleton`, `AIName`, `AIOnly`, `AIIgnoreBody`, `UnalertDamageFactor`, face keys); no use of the AI-only keys found | the AI body files are client files (rendered from the create's model block); the row keys are effectively fixed |
| `WEAPONS` | yes (weapon table; its checksum feeds the 0xac integrity answer, S2C §3.2) | AI weapon rows must not change in the client copy; server-side overrides are free |
| `LAYOUT.TXT` `[CooperativeMode]` | yes (HUD: NPC bar, result panel, mission captions, mode pictures) | client presentation |
| rank table (`SmallIcon<n>` keys) | yes (marker rank icon for `npc_rank`) | the server only picks the index |
| CRes strings 0x5a0, 0x1896 | yes | fixed client texts |

Server-chosen values the client only displays (the mod surface on the wire): `npc_caption` (any text), `npc_rank`,
`npc_team`, `npc_kind` (0, 1, 2, 4), the health fraction, lives (`b`), points, goals, timers, texts and the six
result values.

### 3.4 World objects of the two co-op worlds (OBSERVED: ROM, `dc-world`)

Class names by `sha256[:16]/len` with our role words. Map13 world: 3,017 objects in 38 classes; Map18 world: 399
objects in 32 classes. Only AI-related and gameplay classes are listed; the rest are lights, sounds, effects and
geometry helpers.

| class (hash) | our role | Map13 | Map18 |
|---|---|---|---|
| `da1d7de44f7660e9/8` | AI volume | 904 | 106 |
| `b7321ac39fb70c9e/8` | AI region | 4 | 1 |
| `43c6e371089f5553/11` | AI guard node | 230 | 0 |
| `5d075fec0fbec2ea/12` | AI patrol node | 183 | 8 |
| `e07d42a5d27238d6/15` | AI use-object node | 621 | 0 |
| `a58c4bb4deed79bb/8` | placed AI character | 266 | 12 |
| `89bb4efe4151b8b5/7` | spawner | 260 | 40 |
| `8b9c643731c94119/7` | trigger | 151 | 26 |
| `6d267057c5c0d640/13` | target trigger | 14 | 3 |
| `86ea234676d3a48e/15` | activate trigger | 4 | 0 |
| `9062c0280952f80f/14` | mission trigger | 1 | 0 |
| `45c6a1b82cfa6603/14` | message trigger | 1 | 0 |
| `6d0d76d5a79188c0/14` | caption trigger | 1 | 1 |
| `4c7eb79939e993f1/12` | timer trigger | 1 | 0 |
| `6c64a55461d65e44/12` | event counter | 1 | 2 |
| `892748f74ce86ab8/14` | startup command | 4 | 0 |
| `6fe7e0eb8921d10c/14` | player start point | 32 | 8 |
| `0878a7b251301f5d/14` | game control object | 1 | 1 |
| `c25f64269d13d012/16` | object spawn point | 0 | 2 |
| `4713c0097e04864f/9` | poison gas volume | 0 | 13 |

No class with a firing-node role exists in either world (the use-object nodes are the closest, PLAUSIBLE). Property
layouts of these classes were not part of this task. The properties a server needs (gap G-1 of dserver-fireteam, folded by spec-fold-8; OBSERVED: ROM, by hash key and
count): the spawner's target property `978354db0c00fc78/6` names a placed AI character object on every spawner of the Map13 world (260 / 260) and on 11 of the 40 of the
Map18 world; the placed AI character's body-row property `f406ea5ca130ffb5/13` equals an `[AIModel<n>]` `Name` on every one (266 / 12); its right-hand property
`c969c8aa86333373/9` (the same key as the weapon socket name) equals a `[Weapon<n>]` `Name` (260 / 260 and 8 / 12); a real health-maximum property `b6973b50181c00cf/12` is on
all; a template bool `0575f29df888a27e/8` is set on 260 / 8. Slice 1 reads them by hash (`world::coop_objects`).

**The basement door's dark back face (feat-fireteam-client2; OBSERVED: ROM render data, printed by a local probe, not
kept).** The round-11 rotating door of the Cabin Fever basement is a nested render world of 12 triangles, all in the
lightmap bucket (14) with one 64 x 16 lightmap: the face toward the cabin side (normal -z) reads texels of 29..71, the
two narrow side faces 0..11, the top and bottom 0..5, and the face toward the basement (normal +z) **0 in every
texel**. A moved world model is drawn by the section renderer under the object's transform (RENDER_2009 §5.1 step 6,
EVIDENCE engine+0x1a9610) with its own lightmaps, so when the door has turned past a right angle toward the viewer
that face is black in the 2009 renderer too; the black face of a moving door is the map's baked data, not a lighting
fault of the client. DeCombat draws it the same way (REN-62); no change. Whether the 2009 lightmap baker ran with the
door closed is not known.

### 3.5 Statements to effect, explosion and sound objects (finding 2026-12-07)

What the 2009 server sent when a world statement switched one of these on is not in any capture (the reference
stack has no co-op; no co-op capture exists). What the specs do settle:

- **The client does not run the statements itself.** It scans the world's objects for light classes only (3.3,
  `FMT_DAT85.md`, engine+0xcea90), so effect, explosion and sound objects (and the commands that switch them) exist
  on the client only as the server sends them. "Nothing sent, the client does it" is ruled out.
- **Effects** reach the client only as shell object messages (`UDP_SESSION_2009_B.md` §7, §8: the engine has no
  effect message). The one form a real client accepted for a world effect is the placed-effect object (kind 0, type
  0x64 + its text, B §3.5.1, REFERENCE). DeCombat creates that object for `on` and takes it away for `off`, a hide
  or a removal (DSV-693, the death-effect path of DSV-117 / DSV-118). PLAUSIBLE.
- **Explosion objects** are never created on the client (B §3.5.1: never created). DeCombat sends the blast record
  of a thrown round's blast (S2C §8.2, REFERENCE) with the area damage the object's properties give (DSV-119 /
  DSV-693). PLAUSIBLE.
- **Sound objects:** the switched-on ones of a world travel as tracked sounds of the world-load group
  (`AUDIO_2009.md` §14.1, REFERENCE). How a sound object switched on (or killed) later by a statement reaches the
  client is open there (§14.2 "Open"); DeCombat sends nothing for it. Desert Thunder has two such statements (the
  vehicle engine's `kill`, the ending sound's `on`), the round world one per cut scene (rounds 11, 16, 20).
- Still skipped and not decided by any spec: the target triggers (WP_ objects: AI target markers; server state, not
  on the client), the props' `visible` / `remove` (the laptops of the sub-missions: whether the 2009 server created
  props is open), the key framer of the ending camera, the world properties' `farz`.
- **Drawn on DeCombat's own client (OBSERVED 2026-12-08, headless DeCombat client, Cabin Fever Hard from round 11):** the
  round-11 cut-scene effect object reaches the client and its group exists in the client's effect library; the frames
  at its creation show the cut scene (camera at the door, the door breaking open, the round's boss stepping out). Of
  its keys the client draws the model, sprite and camera-shake keys; its trail keys (8 of 22 in the round-11 group, 14
  of 31 in the Hard round-15 group) are skipped, as every trail key is (the client has no trail key type yet: a client
  gap, not a server one). The Desert Thunder trap floors' explosion group has no trail keys.

### 3.6 The way to the Desert Thunder hostage room (finding 2026-12-08; OBSERVED: ROM, the world's statements and objects read at run time)

- **The stair doors.** The four pairs of rotating doors of the two stairwells up to the hostage floor start locked.
  Four of their halves carry a locked command (run when a player presses use at the locked door, DSV-560): it fires a
  logic trigger (a 16-unit cube under the level, no player can enter it) that unlocks the **other** stairwell's two
  doors, enables that side's AI volumes and spawns its upper-floor AI. Nothing else in the world fires those triggers.
  DeCombat runs the locked command on use (DSV-560); the test below shows the other side unlocked.
- **The upper floors are traps.** Each upper floor between a stairwell and the hostage floor is a named world model,
  solid at the start (not in the level model, so a navigation grid over the level model alone shows the hostage
  floor as an island). A player box across each floor's only passage (a laser) drops that floor when entered: the
  floor and its partner model are removed, a debris model under it becomes solid, a kill volume runs for 3 s, the
  other floor's box is locked and its laser and sensor removed. A breakable sensor on one floor fires that floor's box
  when shot. After a floor fell, its debris is a ramp from the ground floor up to the hostage floor.
- **So a player finishes the map** by unlocking a stairwell (use at a locked stair door), dropping a floor (shooting
  the sensor, or walking into a laser and falling with the floor) and climbing the debris, or by crossing the floor
  whose laser the drop of the other one removed, then the double door and the hostage door (its opening statement
  moves the goal list, DSV-690). Test `rom_desert_thunder_stair_doors_open_from_the_other_side_and_a_way_leads_to_the_hostage_door`
  (`coop_mission_rom.rs`): the use at a locked stair door unlocks the other side's four doors; with the sensor broken
  no trap box stays armed; a grid walk over the level model and the models solid at that moment, kept out of armed trap
  boxes, leads from the first checkpoint to the hostage door through unlocked doors only, and the use key there moves
  the goals. Since round 5 that grid also holds the world's player clips (blocker polygons, DSV-760). Not checked:
  the client's own collision with the debris model.
- **The wall before the first checkpoint (finding 2026-12-08, round 5; DSV-760).** The "invisible wall" a walking
  client met at z about -5650 is not a stage gate: no door, turning object or switched model stands there. It is the
  world's player clips, a fence of upright blocker polygons across the open ground with one opening, which every client
  collides with (MOVEMENT_2009 §9.6; DeCombat's client too, `dc_sim::from_world::collision_world`). The server's own
  trace model holds no clips, so a walk planned over it (the round-4 step file) ran into the fence beside the opening.
  The first stage's goal is completed by entering the first checkpoint box behind the two use doors past the opening
  (the box's statements complete goal 0 and add goal 1); no kill is needed, so the AI alive limit does not matter for
  it. Nothing on the server changes. Test `rom_desert_thunder_first_wall_is_the_player_clips_and_their_opening_leads_to_the_checkpoint`
  (`coop_mission_rom.rs`): upright clips stand in the open between the start and the checkpoint, no turning object or
  gate stands at them, and a grid walk over level, gates and clips reaches the checkpoint, whose box completes stage 1.

### 3.7 The co-op score board (finding 2026-12-08; built in DeCombat in round 5, CLI-1977..1979)

- **It replaces the ordinary board in class 5 (EVIDENCE cshell+0x61e40):** the per-frame update reads input action
  0x5e (the score key) and two dwords of one shell object at byte offsets +0x4c0 and +0x4f8 (the C indexes an `int`
  pointer: `[0x130]`, `[0x13e]`; DISASM cshell+0x62898, 0x628a2; what they stand for was not traced). Key down and
  both zero: in class 5 it calls the co-op board's show (cshell+0x7d530 with 1), in every other class the ordinary
  board (cshell+0xc28e0 with 1); otherwise the same calls with 0.
- **Show and hide (EVIDENCE cshell+0x7d530, cshell+0x7cac0):** with the board's forced flag (+0x10) clear, a press
  that finds it not open (+0x50 clear) sets +0x50, shows the container (+0x80, its vtable +0x9c with 1), refreshes the
  board's caption line (cshell+0x7b1f0) and plays the sound named by the client key `ScoreWndOnOffSound`; a release
  that finds it open clears +0x50 and hides the container (no sound on the release). With the forced flag set the
  board is shown whatever the key (no sound).
- **The forced flag is never set (EVIDENCE cshell+0x7caf0, cshell+0x49a40):** cshell+0x7caf0 returns at once outside
  class 5; with 0 it clears +0x50 and +0x10 and hides the board, with 1 it stores the tick count and sets +0x10. It has
  four callers (the C of the whole client): the board's creation cshell+0x7d0d0 and the 0x44, 0x45 and 0x46 cases of
  the message dispatcher cshell+0x49a40 (the dispatcher of the match messages, not a handler). Their pushes (DISASM):
  the creation 0, 0 (cshell+0x7d4e0..0x7d4e4: `push ebp` twice, the register the C of cshell+0x7d0d0 shows as 0); 0x44 0, 0 (cshell+0x49d5c..0x49d60); 0x45 0, 0 (cshell+0x4a59a..0x4a59e);
  0x46 1 and the `win_team` byte (cshell+0x4a9d7..0x4a9da), only on the branch of the classes other than 5 (cshell+0x4a98c
  `cmp edi, 5`), where the function returns at once. So 0x44 and 0x45 close the board; the 0x48 case does not call
  it (it calls cshell+0x76db0(0, 0), cshell+0x4ab30..0x4ab38). In class 5 the 0x46 case calls cshell+0x7cac0 with 0
  (cshell+0x4a9b4..0x4a9b6), which hides the container and leaves +0x50 set (the key must go up and down again to
  show it). Both 0x46 branches then call cshell+0x76db0 (the co-op result panel): with 1 and the panel time in class 5
  (cshell+0x4a9bb..0x4a9c0), with 0, 0 otherwise (cshell+0x4a9df..0x4a9e9).
- **Its parts (EVIDENCE cshell+0x7d0d0):** once per match: the container from cshell+0x7b650 with the
  `[CooperativeMode]` `ScoreBoardBackTex` picture at the ordinary board window's place and size (the HUD set's
  window keys, cshell+0x51f60 / 0x51fd0); the HUD set's score picture (cshell+0x521f0) at the result mark's place and
  size (cshell+0x52180 / 0x52110); the column header (cshell+0x7ae70: for each column a `[CooperativeMode]` `Pos_*`
  point and `StringID_*` string id, columns name, clan, kill, death, mission, best life time, best kill, play points,
  in the header font of the HUD set); the own row's bar (the same texture, `Player_SelectMeRect`); a text control at
  the HUD set's `MyServerInfo*` keys for the caption line. The caption line (cshell+0x7b1f0) is two client texts and a
  number (a field +0x7c of a shell object, plus 1) joined (which texts: not traced; DeCombat does not draw it). The
  operation picture is added to the same container (§2.6.1, cshell+0x7b370).
- **The rows (EVIDENCE cshell+0x7b910, cshell+0x7d980, cshell+0x7e5d0, cshell+0x7ea90):** one row control per player
  with the `[CooperativeMode]` `Player_*Pos` points (the same key texts the ordinary board reads in the HUD set):
  place number, level icon (the HUD set's level size), name, clan mark, clan name, and centred kill, death, mission,
  best life time (hours : minutes : seconds), best kill and play points (groups of three digits joined by a comma
  the function writes itself). The rows are sorted by play points (greater first), then kills (greater), then deaths
  (smaller). Each row has a state byte (+0x7dc, written by cshell+0x7ea90 from an argument cshell+0x2c430 passes):
  rows with 1 get a place number and are placed, at most 12, at the HUD set's row origin (cshell+0x53100) plus the
  row step (cshell+0x53170) per place, relative to the window (DISASM cshell+0x7da1c..0x7da31: x from the origin's
  +0x28, y from its +0x2c plus the step times the place index); rows with 3 go to a second list at the origin held at
  +0x40 / +0x44 (x / y, same step, at most 12, cshell+0x7da57..0x7da6b) with most of their texts hidden (cshell+0x7a280); a row with any other value is
  hidden (cshell+0x7d980). What the values stand for was not traced. The own row gets the bar at (x - 2, y + 1)
  (DISASM cshell+0x7dbfc..0x7dc47; width the word +0x9c, set to 286 at the creation, height 28.0), colour
  0x4cffffff; a dead row draws every text in the dead colour.
- **DeCombat (CLI-1977..1979):** `dc-client` `hud::coopboard` draws it in class 5 instead of the two-team board, with
  these rules (open on the press with the board sound, closed on the release, hidden by 0x46, closed by 0x44 / 0x45,
  left by 0x48); every roster row counts as state 1 (DeCombat's co-op roster holds only the match's players; CLI-1977);
  the row values are the roster's kills and deaths, the 0x6b mission value and the result screen's total score, kill
  score and longest lifetime (CLI-1977: the 0x6b handler's arguments to the board are not mapped one by one). Before:
  the score key showed the ordinary two-team board (Alpha and Bravo halves) in a Fire Team match (OBSERVED on DeCombat's
  own headless client 2026-12-08).

### 3.8 What stops the co-op AI's sight (DeCombat's default DSV-761, round 6)

The 2009 server's AI code is not available; how its AI decided that it saw a player is not known. The only evidence
is the 2009 client's segment query: it tests a world object only when the
object's flag word holds the ray-hit bit 0x1000 or the solid bit 0x2000 (DISASM engine+0x40920, `test ch, 0x30`;
query flags engine+0x40970). DeCombat's server takes the same two bits for its AI (our default, DSV-761): the AI's
sight line, which its shots, its rush and its steering probes need, is traced against the level model and every plain
world model whose object is solid, or ray-hit and visible, as the world file gives the `Solid`, `RayHit` and `Visible`
properties (unset: on) and as the world's statements switch them (a round reset restores the file's flags). A plain
model with neither bit (a grille, a decoration) stays open: 30 of Desert Thunder's 50 plain models, 3 of Cabin Fever's
9 (OBSERVED: ROM). Doors, switches, breakables and sky models are left out; a player's shot (DSV-34) and the AI's
navigation (FT-S11) are unchanged. Before: DeCombat's server let its AI see and shoot through crates and shut door
models that a client's own shots stop at.

## 4. Validation items V-FT-n and grade summary

### 4.1 Capture items (none exists; the reference stack has no AI)

All need a DeCombat server sending the forms of this spec to the real client in a class-5 room, captured with
`evidence/captap.py` and the user's GO (REFERENCE_TESTING §4), plus screenshots for the visual items.

| id | what to do and record | settles |
|---|---|---|
| V-FT-1 | create one AI (1.9) and keep it still | the create form is accepted (no error 0x2c, no disconnect); caption, rank icon and bar shown |
| V-FT-2 | AIs with `npc_kind` 0, 1, 2, 4 side by side | bar hidden for 0 and 4 (1.5); boss radar / map icon for 2; infected look for 4 |
| V-FT-3 | sub 0x24 with 1.0, 0.5, 0.29, 0.0 | bar width and the truncation (1.5) |
| V-FT-4 | record byte +0x14 = 0 vs plain count + AI row | any visible effect (1.8) |
| V-FT-5 | `npc_rank` 0, 1 and a high index | the rank emblem next to the caption (1.4) |
| V-FT-6 | remove an AI object with a kind-3 record; separately only hide it | stale HUD entries: ghost icon, nothing, or a fault (1.7) |
| V-FT-7 | shoot an AI | 0x82 with `hit_obj` = the AI (1.8) |
| V-FT-8 | type 0x06 shot effect with an AI shooter | muzzle flash and tracer from the AI (1.8) |
| V-FT-9 | 0xd7 sub 2 with `b` = 3, 1, 0; die each time | respawn text `b - 1`; 0x89 after 7000 ms only while `b` > 0 at the death (2.2, 2.3) |
| V-FT-10 | 0x6b `m1` = 2 and no sub 2; die | the 0x6b path arms (2.1) |
| V-FT-11 | 0x46 class 5 with six distinct values and `stage` 2, 3, 5 | the look of each row and banner (2.6; the field-to-row mapping is DISASM) |
| V-FT-12 | 0xc9 sub 1 with `a` 1, 2; sub 2 / 3 texts | stage display; caption element source (2.4) |
| V-FT-13 | 0x7d `goal` 0, 1, 2 | the mode / difficulty picture (2.1) |
| V-FT-14 | one of the non-player bodies (43 or 71 nodes) with its own clips | animation with three trackers vs one (1.8; the bodies' weight sets sit at the player's indices, DSV-692) |
| V-FT-15 | AI with an empty name | no caption and no bar, radar icon still shown (1.4) |
| V-FT-16 | 0xdb sub 3 to a dead player | the "everyone died" token prompt (2.5) |

### 4.2 Grade summary

| item | grade |
|---|---|
| tail order, widths and object offsets (1.2) | PROVEN / DISASM |
| path selection (`roster_bound` 0 + `has_tail` 1) | PROVEN |
| health conversion x 100 with truncation (create and sub 0x24) | DISASM |
| +0x5ae is the NPC bar percent (reader slot +0x74, bar setter) | PROVEN (chain), DISASM (operands) |
| bar visible only for kinds 1 and 2, only in class 5, only for other-team entries | DISASM / PROVEN |
| kind 2 icons 8 / 3, kind 4 infected flag | PROVEN |
| kind meanings (normal, boss, infected) | PLAUSIBLE |
| empty name = no marker entry | PROVEN |
| `npc_rank` = rank-icon index | PROVEN (lookup), PLAUSIBLE (what it looks like) |
| sub 0x11 refresh does not re-run the init | PROVEN |
| HUD entries removed only by 0x6c / 0x65 | PROVEN; effect of stale entries UNPROVEN |
| no kill feed in class 5 | PROVEN |
| class-5 respawn armed only while own +0x1f8 > 0; 0x6b `m1` and 0xd7 sub 2 `b` write it | DISASM / PROVEN |
| `b - 1` formatted as respawns remaining (CRes 0x5a0) | DISASM (call), OBSERVED (text meaning); never drawn: no +0x94 control (DISASM, 2.2) |
| re-arm needs `a == b` and a dead or observer state | PROVEN |
| result `stage` 2 / 3-4 / 5 = complete / failed / time-out banner | PROVEN (key order) |
| six result values: field targets and rows | DISASM (cshell+0x4a734..0x4a8f6, cshell+0x791e0) |
| 0x7d `goal` = mode picture index; = difficulty | PROVEN / PLAUSIBLE |
| client does not read the AI tables, the GMS beyond world and mission name, or non-light world objects | PROVEN |
| AI body structure counts, class counts | OBSERVED: ROM |
| animation, weapon child, hits, shot effect for AI | PLAUSIBLE / UNPROVEN |

### 4.3 DeCombat proposals raised here (proposed; not in DC_DEFAULTS)

- **FT-C1:** the AI create form of 1.9.
- **FT-W1:** send health as `(percent + 0.5) / 100` (or an exact binary fraction) so the truncation shows the
  intended percent.
- **FT-L1:** lives in 0x6b `m1` at join and 0xd7 sub 2 `[n][n]`; on a death send the new count before 0x67 state 2.
- **FT-R1:** do not remove AI objects during a match; hide (flags) and reuse them until V-FT-6 shows that removal is
  safe.
- **FT-K1:** normal AI `npc_kind` 1, boss 2; 0 only for a deliberately bar-less NPC.

## 5. Where this spec differs from the design document

### 5.1 Against findings F1-F6 of `docs/FIRETEAM_AI_DESIGN.md` section 1

| finding | agreement | difference found here |
|---|---|---|
| F1 tail -> object offsets, path selection | agrees on every offset and on the branch condition | adds the widths (u8, u8, u8, u32, string of at most 257); `rec+0x28` is a rank-icon index into the level table (the design leaves its meaning open, V-FT-2 there); an empty name creates no marker entry; the NPC branch also runs for `roster_bound` 1 when the connection check fails (only outside a network session) |
| F2 health conversion | agrees on x 100.0 and the target +0x5ae | the helper truncates toward zero; the design says "rounded" |
| F3 sub 0x24 | agrees on layout, the `has_tail` condition and the target | the reader **was found** (class slot +0x74 = cshell+0x206d30, read every frame by cshell+0x8b2e0 and fed to the bar setter), so "health bar fill percent" is PROVEN, not PLAUSIBLE; for objects without the tail the 32 bits are not read |
| F4 kind byte | agrees on 2 -> radar 8 / map 3, 4 -> infected, else 6 / 1 | the kind also gates the **health bar**: only 1 and 2 show it (DISASM cshell+0x8b565..0x8b58b, cshell+0x6d350). The design's create table sends 0 for a normal AI, which shows **no** bar; send 1 |
| F5 model table | agrees on record size, order Model then AIModel, and the skeleton lookup answering 0xff for AI rows | a third group (`[Overidable_Model<n>]`) follows the AI rows (count at +0x15b8); +0x15b4 is plain + AI, not the end of the table |
| F6 class-5 respawn | agrees: armed only while own +0x1f8 > 0; sub 2 writes `b`, re-arms when `a == b` | the re-arm also needs own state 2, 3, 5 or 6; 0x6b `m1` writes the same field (initial lives without any 0xd7); the meaning of `b` is shown by CRes 0x5a0 (respawns remaining = `b - 1`), so it is a count including the current life, upgraded from PLAUSIBLE |

### 5.2 Corrections to sibling specs (for a later spec-fold)

| # | spec and place | correction | evidence |
|---|---|---|---|
| C-FT-1 | S2C §8.3 type 0x18 table, row "0x1d, 0x1e, 0x1f, 0x22, 0x25: nothing" | they read nothing but act: 0x1d clears the infected flag and resets (all objects), 0x22 sets +0x540, 0x1e / 0x1f / 0x25 are roster-only; 0x24 reads `[f32]` only for tail objects and sets the NPC bar percent | cshell+0x206260 |
| C-FT-2 | S2C §8.2.1 tail row | name the tail fields and their uses (section 1) | 1.2-1.5 |
| C-FT-3 | GM-MODES §6.2 "Which value feeds the bar's fill is UNPROVEN" | settled: object +0x5ae (create tail x 100, 0xa6 sub 0x24), visible for kinds 1 / 2 only | 1.5 |
| C-FT-4 | GM-MODES §6.2 "Kills of AI" | add: no kill-feed rows at all in class 5 | cshell+0x9d4a0 |
| C-FT-5 | GM-MODES §4.2 and S2C §3.5 row 0xd7 sub 2 | add the dead-state condition of the re-arm, the 0x6b `m1` path and the CRes 0x5a0 text | 2.2, 2.3 |
| C-FT-6 | S2C §2.1.2 co-op block | `stage` 2 / 3-4 / 5 banners; the result field targets of 2.6 | cshell+0x76ee0, cshell+0x77400 |

### 5.3 Gaps found by the first co-op implementation (dserver-fireteam slice 1; folded by spec-fold-8, 2026-10-25)

`FIRETEAM_2009_addendum_gaps.md` (now a stub) listed eleven places where this spec did not say what a server needed. Each is folded where it belongs; what slice 1 did is a
DeCombat choice (FT-S rows of the dserver-fireteam section of `DC_DEFAULTS.md`, PENDING), not 2009 evidence.

| gap | folded into | evidence grade |
|---|---|---|
| G-1 spawner and AI character properties | 3.4 (paragraph under the table) | OBSERVED: ROM (hash keys, counts) |
| G-2 `[AISpawnTable<n>]` keys | 3.1 | OBSERVED: ROM (key names, counts) |
| G-3 state a server may change after the create | 1.5 | PROVEN (1.5) |
| G-4 what "hidden" means for a character | 1.7 | none (UNPROVEN, V-FT-6) |
| G-5 no AI death clip | 1.8 | none |
| G-6 `MissionList<k>` value kinds | 2.4 | OBSERVED: ROM (value kinds only) |
| G-7 `win_team` of 0x46 in class 5 | 2.6, 2.6.4 (DSV-694: the stage code) | S2C §2.1.2; EVIDENCE cshell+0x1326b0 |
| G-8 the `n x bool1` flags of 0x65 | 2.6 | none |
| G-9 the co-op row's default map | 2.1 (paragraph under the table) | OBSERVED: live round 1 log |
| G-10 `LifeCount` vs `MaxLifeCount` | 3.1 | names only |
| G-11 AI shooter in type 0x06 | 1.8 (weapon bullet) | OBSERVED (our client only); V-FT-8 open |

No grade of this file was changed; the gaps add notes, not findings.
