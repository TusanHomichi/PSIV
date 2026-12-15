# Field persistence: characters, inventory, treasure

Retail research began 2026-08-15. Inventory, roster, map flags and chest
rules are implemented, with later native integration recorded in
[CHESTS.md](CHESTS.md), [SAVE_FORMAT.md](../camp/SAVE_FORMAT.md) and
[PARTY_STATUS.md](../camp/PARTY_STATUS.md). Citations below are to
`reference/ps4disasm/ps4.asm` and `ps4.constants.asm` unless stated otherwise.

Status at a glance:

| area | state |
| --- | --- |
| Inventory | **implemented**, `psiv-core/src/inventory.rs` |
| Treasure chests | **implemented**, `psiv-core/src/chest.rs` + `GameState::open_chest` |
| Map-load flag clears | **implemented**, `psiv-core/src/map_load.rs` |
| Character roster | **implemented**, `psiv-core/src/roster.rs` |

## 1. The character record

`Character_Stats` is at `$FFFFF500` with a stride of `$80`, and the RAM map
names all eleven characters individually, which pins both facts without
arithmetic: Chaz `$F500`, Alys `$F580`, Hahn `$F600`, Rune `$F680`, Gryz
`$F700`, Rika `$F780`, Demi `$F800`, Wren `$F880`, Raja `$F900`, Kyra `$F980`,
Seth `$FA00` (`ps4.constants.asm:2398-2409`). Eleven records, `$580` bytes
total, running to `Saved_Vehicle_Stats` at `$FA80`.

The layout (`ps4.constants.asm:9-61`):

| offset | field | width |
| --- | --- | --- |
| `$06` | `profession` | word |
| `$08` | `level` | word |
| `$0A` | `exp` | longword |
| `$0E` / `$10` | `curr_hp` / `max_hp` | word |
| `$12` / `$14` | `curr_tp` / `max_tp` | word |
| `$16` | `status` | byte, bitflags |
| `$18`-`$23` | strength, mental, agility, dexterity | 3 bytes each: base, `_mod`, `_battle` |
| `$24`-`$2F` | atk_pow, dfs_pow, magic_dfs | 2 words each: derived, `_battle` |
| `$30`-`$4B` | fourteen element properties | word each |
| `$4C`-`$4F` | right hand, left hand, head, body | byte each |
| `$52` | techs | |
| `$62` | skills | |
| `$6A` / `$6B` | curr / max skill uses | byte |
| `$7A` | `gain_exp_flag` | byte |
| `$7B` | `physical_prop_save` | byte |

### The three-tier stat pattern

Base, `_mod`, `_battle` is not three copies of one number. Base is the
character's own stat; `_mod` is base plus equipment; `_battle` is the working
copy a fighter carries into a round and that buffs and debuffs move.

`UpdateCharModStats` (`ps4.asm:127814`) computes the `_mod` tier: seven passes,
each summing one bonus byte across the four equipment slots via
`AddItemBonusToCharStats`, which indexes `InventoryData` records of `$16` bytes
each and adds `(a2,d1.w)` to the base.

**This is already implemented.** `psiv-core/src/battle/stats.rs` has it as
`Stats::update_mod_stats`, with the seven-row bonus table transcribed and the
byte-wrapping / word-signed distinction reproduced. Field persistence must
reuse it, not re-derive it.

### `gain_exp_flag`

`$7A`, one byte: set once a character has been in a winning battle, after which
they gain experience even while out of the party. This is what makes the
eleven-character roster necessary rather than a five-slot one — benched
characters keep levelling.

The award routine (`ps4.asm:4735-4782`, reached from `Battle_VictoryMessage`)
does it in two passes, and the details matter for the round trip:

**In the party.** For each occupied slot, `st gain_exp_flag(a0)` sets the flag
to `$FF` **unconditionally** — before any other check. Then `status & $44` is
tested, masking bits 2 and 6 (`StatusDead` and the android dead bit); if either
is set the character gains **no experience**. Otherwise `exp += award`, clamped
to **9,999,999**. So a character who died during the battle still earns the
flag, just not the experience.

**Out of the party.** Gated on `EventFlag_Reunion` being **clear**. While it is,
a second pass walks all eleven records (`moveq #$A, d7`, stride `$80`), skips
anyone already awarded as a party member, and gives the same award to any
character whose `gain_exp_flag` is set — same 9,999,999 clamp. Once Reunion is
set, benched characters stop gaining.

Slot to record is `lsl.w #7, d0`, i.e. id x `$80`, which is a third independent
confirmation of the stride.

## The shared invariant: `Stats` is the persistent record

**Adjudicated 2026-08-15 (team lead): option 1.** `battle::Stats` *is* the
persistent per-character record. `GameState` owns eleven of them and there is no
projection or conversion layer.

The cartridge settles this rather than taste. There is one copy of each
character at `$F500 + n * $80`, and battles read and write it **in place** —
`FillBattleStats` (`ps4.asm:11272`) walks `Character_Stats` itself with
`moveq #$A, d7` and stride `$80`, and the experience award above writes `exp`
straight into the same records. Nothing anywhere copies a character into a
battle-local structure and back. A projection layer would be inventing a seam
the hardware does not have, and inventing a seam is inventing a place to drift.

### The round-trip contract

State survives a battle unless it is in the `_battle` tier.

| tier | fields | survives a battle? |
| --- | --- | --- |
| persistent | `level`, `exp`, `curr_hp`, `curr_tp`, `max_hp`, `max_tp`, `status`, `gain_exp_flag`, `profession`, equipment, element props | **yes** |
| base | `strength`, `mental`, `agility`, `dexterity` | yes — only levelling changes them |
| `_mod` | the same four, plus `atk_pow` / `dfs_pow` / `magic_dfs` | yes — derived from base + equipment by `UpdateCharModStats`, so it changes only when equipment or base does |
| `_battle` | the same seven | **no** — `FillBattleStats` overwrites every one from its `_mod` at the start of every battle |

Stating it as a tier rule rather than a field list is deliberate: a list drifts
as fields are added, whereas "everything except `_battle`" stays true and tells
a reader what to check when they add one.

Two consequences worth naming, because they are the ones a conversion layer
would have got wrong:

- **HP and TP are not restored after a battle.** They are the same words the
  battle spent, so the field carries the damage out. Healing is an explicit act.
- **`_battle` values are persisted, and that is correct.** An earlier revision
  of this section said they must never be written to a save. That was wrong.
  The save routine (`ps4.asm:134843`) copies `#$27F` longwords from
  `Event_Flags` — 2560 bytes, `$F100`..`$FB00`, annotated in the source as
  "save data for the Event Flags through the Vehicle Stats". That span contains
  all eleven `Character_Stats` records whole, `_battle` bytes included, so
  retail saves them.

  The real invariant is narrower and is about reads, not writes: **a `_battle`
  value must never be read before `FillBattleStats` has recomputed it.** It is
  stale between battles; it is simply never consulted while stale.

The oracle's level-up tape is the ground truth for what actually moves, and
pinning the round trip against it belongs to the roster slice.

### The new-game initialiser

The pack already extracts it. `runtime-pack/game_start.json`'s `new_game_init`
carries `character_stats` (routine `0x044652`, source `0x2A8ACA`, applied to all
eleven whether or not they are in the party), `party_slots` (Chaz and Alys, four
empty), `money` (500), `settings`, and the flag banks.

## 2. Inventory — implemented

`Inventory` (`$FFFFF410`) runs to `Current_Money` (`$FFFFF438`): **forty bytes,
one item id per slot, `0` for empty**. It is **party-wide**. The only
per-character item bytes are the four equipment slots in the stat record, and
`ps4.asm:1802-1807` shows the two treated separately — `moveq #3` over
`equipment(a4)`, then `moveq #39` over `(Inventory).w`.

Item ids start at 1 (`ItemID_Dagger = 1`), so `0` is unambiguously empty and can
never collide with a real item.

Two loops in `FieldRoutine_ItemFound` (`ps4.asm:137246`) define the semantics:

- **Counting** walks all forty slots and counts the non-empty ones, then
  `cmpi.w #40, d0 / bcs` takes the normal path only when there is room. It
  counts rather than finding the first gap, so a list with holes counts right.
- **Inserting** scans for the first zero and writes there. **First-free, not
  appended and not sorted** — a hole left by a removal is refilled before the
  tail is used.

One retail detail worth recording: the insert loop has no guard of its own. If
it ever ran on a full list it would fall out of the `dbf` with the pointer one
past the end and write to `-(a0)`, clobbering slot 39. Retail never reaches it
because the count above diverts a full inventory first. `Inventory::add`
returns `MapError::InventoryFull` instead of reproducing an overwrite the
cartridge cannot actually perform.

## 2a. Camp menu Tier 1

`psiv-runtime/src/camp.rs` exposes a renderer-safe snapshot of the live party
roster, forty-slot inventory, equipment names, next-level experience, and
meseta. The session processes input, `psiv-frame/src/camp/` draws the menu,
and `psiv-frame/src/window_plane.rs` + `psiv-godot/src/window_plane.rs` present the resulting plane.
Consumable item commands return to the runtime and mutate `GameState` through
`inventory_mut().remove()` and `roster_mut().get_mut()`. Healing and status
cures use the `item_effects` records from `battle/abilities.json`; EQUIP uses
the pack's type/mask rules through the core equipment seam. The scout and
implementation record is [`docs/camp/EQUIPMENT.md`](../camp/EQUIPMENT.md).

## 3. Treasure chests — implemented

The chest rules (a chest is a field object, its record, opening, and the
`$F120` bank it shares with the extended event flags) are in
[CHESTS.md](CHESTS.md#retail-chest-rules).

## 4. Map load clears flags — implemented

Oracle tape 18 measured a temporary-flag clear 39 frames after arriving on
the destination map, allowing the Xanafalgue to respawn
([measured below](#where-the-temp-event-flags-land-on-hardware)). Temporary
flags and chest flags occupy different banks.

`MapDataManager` (`0x051B38`, `ps4.asm:107815`) is called from
`GameMode_LoadFieldMap` and walks the map record's `$FFFF`-terminated list of
entry ids, dispatching each through `MapDataManagerJmpTbl`. Some of those
routines clear specific `$F140` flags.

- **Which routine**: whichever `MapDataMan_*` entries the *destination* map's
  list names. There is no single clearing routine.
- **Which ids**: an explicit literal list per routine — not a range, not a bulk
  pass, not derived. Seven routines name twenty ids between them, every one
  written out as an immediate.
- **Destination-load-tied?** Yes, and the Xanafalgue case shows it plainly:
  `MapDataMan_NearPiataBasement` is entry `$18` and it appears on map `$012`,
  `PiataAcademyNearBasement` — the map you *arrive* on, not the basement you
  left. That is exactly the oracle's load+39.

| entry | routine | clears | on maps |
| --- | --- | --- | --- |
| `$14` | `MapDataMan_MovingPlatforms` | `$09 $0A $0D $0E $0F $10` | Motavia, Dezolis |
| `$17` | `MapDataMan_Terminals` | `$0B $0C $11 $12` | Vahal Fort, Weapon Plant |
| `$18` | `MapDataMan_NearPiataBasement` | `$13` | `$012` |
| `$3D` | `MapDataMan_GaruberkTowerPart4` | `$15` | `$19C` |
| `$3E` | `MapDataMan_GaruberkTowerPart5` | `$17` | `$19D` |
| `$47` | `MapDataMan_LeRoofRoom` | `$19` | `$0F0` |
| `$84` | `MapDataMan_ClrBioPlantAlarm` | `$08` | Bio Plant exit |

Two clear sites are deliberately excluded because they are not map load.
`FieldObj_EsperGuard` clears `$1A` while the guards animate — that belongs to
the object's routine. And `MapUpdate_ClrChestFlag` (`MapUpdateJmpTbl` entry
`$38`) clears `$A9` every frame, but the disassembly annotates it **"Not
referenced"**: dead code, recorded here so nobody else chases it.

Every id above is a `$F140` id, and `$F140` carries **only** temp flags.
Chest flags are `$F120` bits, and nothing clears them.

### Where the "temp" event flags land, on hardware

[disassembly-discrepancies.md](../source-notes/disassembly-discrepancies.md) proves from ROM bytes that retail has **four** flag banks, not
five: nothing addresses the clone's `Temp_Event_Flags` at `$FFFFF156`, and the
"TempEveFlags" calls dispatch through the door at `$FFFFF140`. Only the name on
that door is wrong. Tape 17 measures the write.

The prediction comes from `ChestFlags_Set` (`ps4.asm:116678`), whose bit
numbering inside a byte is **reversed**: `bset (7 - (id & 7)), (bank + (id >> 3))`.
So `TempEveFlag_Xanafalgue = $13` = 19 must land at byte `19 >> 3` = 2 and bit
`7 - (19 & 7)` = 4 — that is, **`$10` at `$FFFFF142`**.

Measured, walking a short way into the Piata basement:

| | |
|---|---|
| `chestb2` (`$FFFFF142`) | **`00` → `$10` at f24618**, at cell (42,20) on map $15 |
| `tempb0..3` (`$FFFFF156-9`) | **`00` for all 24,880 frames** — never written |
| `extb3` (`$FFFFF123`) | `00` throughout |
| `FieldRoutine_ItemFound` (`$24`) | never runs |

The write lands exactly where the reversed-bit arithmetic predicts, and the
clone's fifth bank stays dead.

The innocent explanation is ruled out rather than assumed away: no chest was
opened (the ItemFound routine never runs), and the basement's own chests write
`$FFFFF123` — which stayed `00`. Nothing but the flag-$13 write can account for
byte 2 bit 4.

No chest shares this bit: chest id `$13` lives at `$FFFFF122` bit 4, in the
`$F120` bank (tapes 20 and 21, [CHESTS.md](CHESTS.md)), and nothing in the
Piata basement writes it.

#### What the flag actually gates, and the flee itself

Map $15 carries exactly **one** object: the Xanafalgue (`object_id` 388),
spawned at cell (44,19). Logging the object columns alongside the flag catches
the whole scripted moment:

- From f24545 the Xanafalgue **runs west** as the party approaches — (43,19),
  (42,19), … (25,19) — at **4 frames per cell**. That is the *fast* step mode:
  the party walks at 8 frames/cell and wandering NPCs at ~32, so the flee is
  twice the party's speed and eight times an idle townsperson's.
- At **f24618 the object despawns** (`obj_id` `$8184` → `0000`) **and
  `$FFFFF142` takes `$10` in the same frame.**

So the flag gates the Xanafalgue's presence, and set-on-despawn is exact —
same frame, no lag.

#### Leaving clears it

Tape 18 routes out of the basement into `PiataAcademyNearBasement` ($12):

| frame | event |
|---|---|
| f24618 | flag sets (`$10`) as the Xanafalgue despawns |
| f25191 | party arrives on map $12, flag still `$10` |
| **f25230** | **`$FFFFF142` → `$00`** — cleared, 39 frames into the new map |

**Retail clears it, in the `$F140` bank.** The clone's "cleared when you get
out" prose is right about the behaviour and wrong only about which bank the
write names.

Set on entering the basement, cleared on leaving: an ordinary scene-scoped temp
flag doing an ordinary temp flag's job. No chest flag is involved in either
direction.

One precision worth keeping: the clear lands **39 frames after arriving on map
$12**, not on leaving $15, so it is tied to loading the destination map rather
than to the exit itself. Whether every map clears id `$13` or only some is
untested.

#### And re-entering respawns it, so the whole thing is repeatable

Continuing the same tape back down the stairs:

| frame | event |
|---|---|
| f25191 | arrive on map $12, flag still `$10` |
| f25230 | flag cleared to `$00` |
| f25823 | back on map $15, flag `$00` |
| **f25857** | **the Xanafalgue is back** — object slot 0 holds id 388 again at its spawn |

So the scene resets completely: **leave, and the flag clears; return, and the
Xanafalgue is there to flee again.** The set/clear cycle can be run as many
times as the player likes.

(Coming up the stairs leaves the party standing *on* the stairs cell, and the
cartridge's anti-ping-pong rule will not fire a warp from the cell you were
placed on, so the tape steps off and back on.)

For `psiv-core`: model **four** banks, not five and not three. The `$F156` bank
does not exist and must never be written. The `$F140` bank takes the "temp"
event flag API. Chests get their own 256-id bank at `$F120`, which is also the
bank `Event_GameStart` preloads. All of them use the same reversed in-byte
numbering, `bit = 7 - (id & 7)`.

### Flag-clear extraction

The extractor now recognizes `flag_clear` writes and the byte-immediate form
used by the retail routines. `rust/psiv-pack/src/maps/effects/` emits the bank
and flag ID and includes them in its census; `rust/psiv-pack/src/maps/effects/contract_tests.rs`
and `decoder/tests.rs` cover the decoding. The core also retains the transcribed
map-load clear table in `rust/psiv-core/src/map_load.rs`. The earlier
missing-decoder task is closed.

## Native integration

The runtime attaches all 155 extracted chest placements to the shared object
pool; they block movement and respond to ordinary input. See [CHESTS.md](CHESTS.md)
for the implemented grant/discard flow and remaining fidelity limits. The old
NPC-only object-pool gap is closed.

Camp status, equipment and SAVE/CONTINUE are implemented. Their focused ledgers
are [PARTY_STATUS.md](../camp/PARTY_STATUS.md), [EQUIPMENT.md](../camp/EQUIPMENT.md) and
[SAVE_FORMAT.md](../camp/SAVE_FORMAT.md). These integrations do not certify every route;
connected proof is the [campaign runner](../campaign/CAMPAIGN_RUNNER.md)'s.

## The roster, as built

`psiv-core/src/roster.rs`. `GameState` owns a `CharacterRoster` of eleven
`Option<Stats>` seats, seated through the battle code's
`PartyMember::seat` / `Stats::from_character` path — no constructor of its own,
because a second way to build a character record is a second way for one to be
wrong.

**The round trip is `absorb`, and it replaces records whole.** `into_party`
hands back the same `Stats` that went in, so nothing is picked out and nothing
is merged. That is what makes "everything survives except `_battle`" true by
construction rather than by maintenance: a field added to `Stats` later
round-trips without anyone remembering to update this.

**`gain_exp_flag`, both passes.** `award_party` sets the flag on every occupied
slot *before* the status check and pays only the living; `award_absent` pays
every other seated character carrying the flag, and returns nothing at all when
`EventFlag_Reunion` (`$DA`) is set. `GameState::award_experience` runs both and
reads Reunion from its own flags. Both clamp at 9,999,999.

Note the asymmetry, which is the cartridge's: the party pass tests status, the
absent pass does not. A dead benched character is paid.

`battle::split_rewards` documents the absent pass as out of its scope —
"that needs the roster of everyone recruited so far, which battle does not
own" — so the two halves meet here.

The level-up tape's numbers, and what the roster persists from them, are in
[PROGRESSION.md](../camp/PROGRESSION.md#pinned-against-the-level-up-tape).
