# Vehicles

Retail vehicle field, battle, palette and scene-entry record for the verified
US **Grand Cross** build, with `grand_cross=1` at
`reference/ps4disasm/ps4.options.asm:10`. This is the Wave 5 follow-up to the
Land Rover slice. The three selectors share the same field-object machinery,
but their collision masks and movement timing are not interchangeable.

## Selector and saved records

`Vehicle_Index` is the selector at `$FFFFF43C` (`ps4.asm:116755-116835`):

| Selector | Vehicle | Saved record | Field sheet |
|---:|---|---:|---|
| `0` | on foot | none | ordinary party |
| `1` | Land Rover | `VehicleRecord[0]` | `LandRover` |
| `2` | Ice Digger | `VehicleRecord[1]` | `IceDigger` |
| `3` | Hydrofoil | `VehicleRecord[2]` | `Hydrofoil` |

Selectors above `3` fail closed. The save layout is unchanged. The runtime
consumes the existing `Saved_Vehicle_Stats` records at `$FFFFFA80..$FFFFFB00`,
documented in [`SAVE_FORMAT.md`](../camp/SAVE_FORMAT.md): current/max HP at `$00/$02`,
the skill mask at `$04`, and eight current/max use pairs at `$06..$15`.
Mounted battle state writes current HP and current uses back to that same
record; no serialization path was added.

The retail static records at `ps4.asm:321152+` are:

| Vehicle | Static HP | STR | AGI | DEX | ATK | DEF | MDEF | Default mask | Uses |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| Land Rover | `$02E4` | 64 | 60 | 70 | 200 | 80 | 50 | `$03` | `8/8` |
| Ice Digger | `$03C0` | 80 | 48 | 70 | 250 | 80 | 50 | `$50` | `8/4` |
| Hydrofoil | `$02A8` | 255 | 96 | 70 | 150 | 70 | 40 | `$0C` | `4/2` |

The battle member is built in `rust/psiv-core/src/vehicle.rs`
(`battle_member`) as retail's `loc_77AE` builds it: static HP from the table
above at every battle's start (`ps4.asm:11309-11310`), the saved record's mask
and current uses. The battle's end copies only the uses back
(`ps4.asm:6372-6389`), so vehicle damage never carries into the next battle.
`battle_member_with_hp` builds the fighter at a given HP for oracle fixtures.

## Mount and dismount

`Vehicle_Boarding_Flags` (`$FFFFEC7F`) is the *tile's* answer, not the map's:
as the camp menu opens, `FieldRoutine_Menu` samples the raw collision under the
party's 2×2 footprint (`loc_45806`, `ps4.asm:90594-90646`), keeps the maximum,
masks it to four bits and reads `VehicleBoardingFlags`
(`$057C02`, `ps4.asm:117126-117135`, table at `:117189-117199`):

| Standing raw collision | `VehicleBoardingFlags` | Allowed item mounts |
|---:|---:|---|
| `$0` normal ground | `$07` | Land Rover, Ice Digger, Hydrofoil |
| `$9` Motavia water | `$04` | Hydrofoil only |
| `$A` sand | `$07` | Land Rover, Ice Digger, Hydrofoil |
| `$B` Dezolis snow/ice | `$07` | Land Rover, Ice Digger, Hydrofoil |
| `1` map-change tile, `8` solid, everything else | `$00` | none |

**Correction:** this section said the index was the *low nibble of the map
id*; it is the low nibble of the standing raw collision. `loc_45806` returns
the four-cell maximum in `d7` and `FieldRoutine_Menu` masks *that* with
`andi.w #$F` (`ps4.asm:117132-117134`), so `$A`/`$B` are the sand and snow
rows rather than map ids — which is also what makes the raw-`1` row (`$00`)
the "no boarding on a transition tile" rule. The flags are filled once, as
the menu opens; nothing moves while a menu is up.

The item actions then require *both* the overworld — `(Field_Map_Index & $FFF0)
== 0`, i.e. map ids `0..$0F` — and the corresponding flag bit
(`ps4.asm:123419-123465`). Three items carry boarding actions, and
`ItemActionPtrs` (`:123355-123400`) is the cartridge's whole field table:

| Item | Action | Accepts | Refusal text (`loc_5C2EA`) |
|---|---|---|---|
| LAND-ROVER `$96` | `ItemAction_LandRover` `:123419` | overworld + bit 0 → Event `$09` | "Can't get on it here!" (`loc_2AA2C8`) |
| ICE-DIGGER `$97` | `ItemAction_IceDigger` `:123436` | overworld + bit 1 → Event `$0A` | "Can't get on it here!" |
| HYDRO-FOIL `$98` | `ItemAction_HydroFoil` `:123453` | overworld + bit 2 → Event `$0B` | "Can't get on it here!" |
| PENNANT `$94`, WOOD-CARVIN `$95` | `ItemAction_Pennant` `:123470` / `ItemAction_WoodCarvin` `:123484` | map `$5E` Chaz's house → Event `$97`/`$98` | "It's a waste\nto put it here!" |
| PSYCO-WAND, DYNAMITE, ALSHLINE, ECLPS-TORCH, AERO-PRISM | `ItemAction_Nothing` `:123498` | never | their own record |
| the map item `$8C` | `ItemAction_Map` `:123405` | map `0`/`1` → the map screen | "Cannot be used here!" |

An accepted action destroys every window and sets `Routine_Exit_Flags` bit 1,
which `Field_MenuExit` turns into `Game_Mode_Routine = $C`, the field's event
routine, so the scene runs with no menu over it (`ps4.asm:123419-123431`,
`117150-117169`). A refused one opens the message window with the item's own
text. An item the table does not name — any ordinary weapon or armour —
returns its own id from `loc_5C0B0` (`:123337-123353`), which the caller's
`beq` reads as "consumed": the menu is destroyed and nothing is shown
(`loc_5B7E4`, `:122596-122600`).

`rust/psiv-runtime/src/item_action.rs` is the port's transcription of that
table and of those messages, `psiv_core::boarding_flags` is the terrain rule,
and `Session` runs an accepted event through the same hand-off the Aiedo inn
uses (`rust/psiv-runtime/src/session/menu_scene.rs`).

### What a map load does to the selector

`Vehicle_Index` does not survive a load: both loader routines clear it unless
their own `Map_Load_Flags` bit is set, so **walking through a map-change tile
parks the machine** and the party steps out of town on foot.

| Routine | Entry | Keeps the objects and the vehicle when | Consumes the flags by |
|---|---|---|---|
| `GameMode_LoadFieldMap` (`ps4.asm:107505`) | a warp (`MapTrans_*`), a teleport, the battle return | bit 0 (after a battle: `bset #0` at `:118057` and `:120803`) or bit 2 (after a cutscene: `:120746`) | `andi.b #$80` (`:107594`): bit 7 survives, the rest is spent |
| `RefreshMap` (`:121767`) | a scene's own `LoadMap` op, an in-place event refresh | bit 3, "keep objects (used for map refresh during events)" (`ps4.constants.asm:2156`) | zeroing the byte (`:121835`) |

Both call the same party placement and object walk, so a scene's `LoadMap` and
a warp differ only in which bit spares the machine. `Map_Load_Flags` is a
one-shot byte: a scene sets it with its own `bset`/`bclr` writes, and the next
load spends it.

Story events can set a selector directly. `Event_BoardingLandRover`,
`Event_BoardingIceDigger` and `Event_BoardingHydrofoil` are Event indices `9`,
`$A` and `$B` (`ps4.asm:120583-120585`, `144950-145127`). They overlap the
party, build the sprite table, write LandMaster only if `Saved_Sound_Index`
differs, stage the art and replace the party object ids with one vehicle body.
They mask sprite X with `$FFEF`, add `$10` to sprite Y before the same mask,
and conditionally refresh objects/sprites and block on `Event_MoveCamera`
speed 2 when either *original* coordinate has bit `$10`. Only then do they
write selector `1`, `2` or `3`. Standing cells have pixel Y `(cell.y-1)*16`,
so `(114,177)` is aligned and odd X/even standing Y is off-grid. The port's
shared `boarding_snap` rule, scene op and existing runtime camera glide carry
that ordering. A scene-only body occupies the draw slot during the blocking
pan, before the persistent selector is written. Runtime compares its
`Saved_Sound_Index` word and emits the two sound writes only on a mismatch;
Godot plays the chosen sound without deciding the branch. The selected
`Vehicle_Index` then draws the same machine from the pack's sheet and map
palette. The Ice Digger is
story-live:
`Cutscene_DarkForce1Defeated` removes the Canceller, adds Ice Digger and sets
flag `$89` (`docs/scenes/48_DarkForce1Defeated.md`). That is the Dezolis/snow
route; it is not a generic Land Rover recolour.

`Event_GettingLandRover` writes `Vehicle_Index` twice (`ps4.asm:147452`, then
`:147483`): once before its `bclr #3` + `RefreshMap` (`:147459-147460`), which
parks the machine again, and once after the field object is rebuilt
(`$06E09A`). The port's transcription keeps both writes, so that scene's own
refresh follows the same rule as any other.

The runtime's `set_vehicle_index` anchors a selected machine at the leader's
current cell. The three ITEM boarding scenes first sync the party to the
snapped cell, including followers, and wait for a required pan before calling
it; story and save selectors still use their own placement paths. Dismount is
Event `$10`, `Event_GettingOffVehicle`
(`ps4.asm:145343-145440`): it samples the four-cell standing footprint at the
current anchor, accepts only an unsigned maximum of raw collision `0`, then
rebuilds the party objects and writes selector `0`. Any other raw value opens
the retail refusal window and leaves the selector mounted. The port runs that
event as a scene ([207](../scenes/207_GettingOffVehicle.md)): the core's
mounted Action edge reports `VehicleEffect::GetOff`, the runtime installs
`$10` with the leader on the machine's cell, and the scene's own
`GetOffOp::BranchIfBlocked` makes the decision.

**Where a dismount leaves the party.** Both of the cartridge's
dismounts rebuild every character object on `Character_1`, which is the
machine's body while mounted, copying its position, destination and facing
(`Event_GettingOffVehicle`, `loc_6BF4E`, `ps4.asm:145362-145380`; the mounted
branch of `Event_EclipseTorchUsed`, `loc_701DE`, `:149559-149577`). The port's
party objects stay where the party boarded while the machine drives, and
`set_vehicle_index(0)` used to drop the machine and leave them there: the
torch scene put the party back at Jut's door, 66 cells from the trees. Now a
dismount from a mounted state stacks the party (and a running scene's party
actors, `SceneRunner::park_party`) on the machine's cell and facing before the
machine goes (`rust/psiv-runtime/src/vehicle.rs`; test
`field_entry_tests::a_dismount_stands_the_party_on_the_machine`). A map load
that parks the machine is not a dismount and keeps its own placement
(`apply_map_load_flags`). The route's 50-chapter prefix, which crosses
`Event_SavingKyra`'s dismount, is byte-identical with the change.

## Field art and movement

Retail's field vehicle object uses the Nemesis art at `loc_51A7A`
(`ps4.asm:107728-107747`), the vehicle mapping tables at ROM
`$047EF4`/`$047F04`/`$047F14` (`SprMapsPtrs_LandRover` (`ps4.asm:94416`),
`SprMapsPtrs_IceDigger` (`ps4.asm:94422`), `SprMapsPtrs_Hydrofoil`
(`ps4.asm:94428`)), and palette selector `$60` (`CRAM` line 3).
The pack emits the three decoded sheets and their mapping-defined sequences:

| Selector | Nemesis art | Decoded bytes | Frames | Mapping table |
|---:|---:|---:|---:|---:|
| `1` | `$296320` | 3,200 / 100 tiles | 8 × 40×32 | `$047EF4` |
| `2` | `$296A54` | 3,200 / 100 tiles | 8 × 40×32 | `$047F04` |
| `3` | `$2971A4` | 1,664 / 52 tiles | 4 × 40×32 | `$047F14` |

Land Rover and Ice Digger have two frames per direction; their left/right
entries mirror mapping indices `6/7`. Hydrofoil has one frame per facing and a
left mirror at index `3`. The mapping duration byte is `$04`, emitted as five
display ticks. The generated files are `sprites/vehicles.json` and
`sprites/vehicles/*.png` in the ignored runtime pack.

`VehicleMove` (`ps4.asm:93478-93599`) moves on a 32-pixel unit. Its table at
`loc_47C28` (`ps4.asm:94079+`) is:

| Table block | 8.8 constant | Frames / 32 px | Pixels / frame |
|---:|---:|---:|---:|
| `0` | `$0200` | 16 | 2 |
| `1` | `$0400` | 8 | 4 |
| `2` | `$0800` | 4 | 8 |

The retail default `FieldObj_Step_Offset` is `1` (`ps4.asm:87729, 87741`).
Land Rover and Ice Digger therefore move at 4 px/frame. Hydrofoil adds `$80`
to the table pointer before choosing the block (`ps4.asm:93478-93548`), so
the same selector moves at 8 px/frame. Hydrofoil selector `2` would read past
the retail table and is rejected by the clone rather than assigned an invented
speed.

The standing footprint is `(0,-1),(1,-1),(0,0),(1,0)` in 16-pixel party-cell
coordinates. Directional samples from `UpdateVehicleCollision`
(`ps4.asm:90562-90588, 90694-90810`) are:

```text
right: ( 2,-1), ( 3,-1), ( 2,0), ( 3,0)
left:  (-2,-1), (-1,-1), (-2,0), (-1,0)
down:  ( 0, 1), ( 1,1), ( 0,2), ( 1,2)
up:    ( 0,-3), ( 1,-3), ( 0,-2), ( 1,-2)
```

The selector-specific collision pointers at `loc_45C46`
(`ps4.asm:91065-91094`, tables `91222-91280`) admit these raw terrain values:

| Selector | Crossable raw collision values | Domain |
|---:|---|---|
| Land Rover (`1`) | `0`, `1`, `$A` | normal, map-change, sand |
| Ice Digger (`2`) | `0`, `1`, `$A`, `$B` | normal, map-change, sand, Dezolis snow/ice |
| Hydrofoil (`3`) | `0`, `1`, `9`, `$A` | normal, map-change, Motavia water, sand |

Everything else blocks that selector. The foot table treats raw `8/9/$A/$B`
as blocking, so the vehicle footprint and masks are real behavior differences,
not presentation metadata.

Map-change raw `1` is handled by the vehicle transition path and standing raw
`1/2` plus directional raw `1` provide the retail transition/encounter grace.
Vehicle random encounters use `UpdateRNGSeed & $7F` (1 in 128), while the foot
path uses `& $1F` (1 in 32). `FieldRoutine_VehicleControls`
(`ps4.asm:116805-116884`) runs collision, map transitions, scene events,
random battles, input and object updates in that order.

## Vehicle battle surface

`FieldRoutine_Battle` (`ps4.asm:117926-117949`) selects music `$96`
(`CyberneticCarnival`) while mounted and `$95` (`MeetThemHeadOn`) on foot.
The Godot path dispatches `$96` for mounted random/debug battles. Retail's
`loc_78EE` (`ps4.asm:11408-11414`) replaces the ordinary party with one
vehicle fighter whose id is `Vehicle_Index + $B` and sets `Obj_Fighters = 1`.
The runtime uses `Battle::start_vehicle`, keeps the saved member's current
uses in the battle copy, halves the vehicle reward surface, and copies current
HP/current uses back to the selected record on exit.

The plain Attack is the vehicle's **own** swing, not `Character_Attack`. The
vehicle menu's first option writes command 6 (`loc_684A`, `ps4.asm:9852-9878`),
and `loc_5B8E`'s seven-entry table (`ps4.asm:8410-8416`) sends command 6 to
`loc_AF9C` (`ps4.asm:16810`), so `Character_Attack`'s weapon check and its
`Character_AttackActionOffs` dispatch are never reached. `psiv-core`'s
`resolve_attack` routes a vehicle fighter to `battle/vehicle_attack.rs`'s
`resolve_vehicle_attack` before that check: one target (`loc_1152`), the hit
passes its attack object's wind-up decides (below), and the damage from
`loc_280A` — the **target's** energy property (`element_factor(2)`), with the
actor's hands never read.

How many `loc_B6A2` passes a swing draws is the vehicle's own, and the attack
object state 4 creates is what says so (`loc_B15C`, `ps4.asm:16964-16968`; the
object ids name routines in the table at `ps4.asm:74660-74662`):

| `Vehicle_Index` | record | attack object | `$1C` wind-up | hit passes |
|---:|---|---|---:|---:|
| 1 | Land Rover | `$644` `BattleObj_LandRoverAtk` (`ps4.asm:82940`) | `#$C` (`82945`) | 3 |
| 2 | Ice Digger | `$648` `BattleObj_IceDiggerAtk` (`ps4.asm:82991`) | `0` (`82996`) | 2 |
| 3 | Hydrofoil | `$64C` `BattleObj_HydrofoilAtk` (`ps4.asm:83066`) | `#$C` (`83071`) | 3 |

The object's first state hands the vehicle's `action_routine` back to 5
(`move.w #5, $32(a0)`) once its wind-up expires, and only a **nonzero** wind-up
adds a pass: a `#$C` wind-up counts down for thirteen frames and lands the write
after state 5 has already moved the vehicle on to 6, so state 5 runs again
(three passes), while a zero wind-up expires in the creation frame, before state
4's own `addq.w #1, $32(a4)` — the write changes nothing and state 5 runs once
(two passes). `hit_passes` is that rule, one entry per `VehicleData` record; the
last pass decides either way, because `loc_B6A2` blanks all nine hit flags
before each one. Both captures measure it: the Land Rover's swing has passes at
f25059, f25060 and f25072 landing 165, the Ice Digger's at f25058 and f25059
landing 212 from its own 250 attack byte
([`BATTLE_ORACLE_FORCED.md`](../oracle/BATTLE_ORACLE_FORCED.md) §5.1).

### Vehicle skill menu

Retail's main battle options are `ATTAC`, `OPTIN`, `RUN`
(`Battle_VehOpenMainOptions`, disassembly around `$0007B4`). Selecting `OPTIN`
opens `Battle_VehOpenSkills` (around `$001CEA`): a 14×6 window, two columns,
with the eight vehicle names from `VehicleAttackNames` and the current/max
use pair from the saved battle record. A zero-current entry remains visible but
is drawn with the disabled cursor word (`$C000`) and cannot be accepted; an
available entry uses the normal cursor word (`$E000`).

`rust/psiv-frame/src/battle/vehicle_ui.rs` and the battle screen now reproduce
that surface. The menu is mask-driven, keeps the current/max pair visible,
supports the two-column cursor, disables zero-use entries, and decrements the
screen copy on acceptance. `Command::VehicleSkill` validates the same mask and
use count in `psiv-core`; a valid command decrements the battle copy and emits
`BattleEvent::VehicleSkillUsed`, so the runtime save bridge persists the
decrement. Invalid commands emit `VehicleSkillRejected` and do not attack.

The actual 44-entry skill-effect dispatcher and vehicle effect animation are
now transcribed for every record present in the retail vehicle masks. The
dispatcher is `rust/psiv-core/src/battle/vehicle_skill.rs`; it keeps the
cartridge's ordinary hit-flag pass, then reads bytes 1–6 of
`VehicleSkillData` (`ps4.asm:321275-321299`) for the damage/effect path. It
never turns an unavailable record into a physical attack.

| id | name | effect | power byte 4 | resistance byte 5 | element byte 6 | proven animation path |
|---:|---|---|---:|---|---:|---|
| 1 | CLUSTER | damage | `$80` | defence | physical | standard damage result |
| 2 | GRAVITN | damage | `$F0` | magic defence | gravity | standard damage result |
| 3 | TH.GRID | damage | `$00` | magic defence | lightning | standard damage result |
| 4 | X-BURST | damage | `$F0` | magic defence | energy | standard damage result |
| 5 | NAPALM | damage | `$80` | magic defence | fire | standard damage result |
| 6 | NOTHING | damage | `$80` | defence | physical | standard damage result |
| 7 | N-SPHER | death | `$20` | mental | destroy | `BattleObj_DeathEffect` (`ps4.asm:8658`, `74778`) |
| 8 | NOTHING | damage | `$80` | defence | physical | standard damage result |

All eight records use strength (byte 2) and all-enemy range (byte 3). Damage
uses `Battle_CalculateDamage` with strength as attack, the selected resistance,
the selected element factor, and byte 4 as the power bonus. N-Spher first takes
the same proven damage path, then runs `AbilityEffect_Death`'s separate chance
roll (`ps4.asm:9098`, `9513-9608`) against mental resistance and the Destroy
factor; a landed effect marks the target dead and emits the vehicle effect
timeline event. The Godot timeline consumes that event without adding a fake
vehicle-specific damage number; the existing resolved-damage and death beats
carry the visible result.

### Mounted scene battles

The scene census gives the retail answer. The three Dezo campaign routines that
can run while the party is mounted are explicit:

| Scene | Retail behavior |
|---|---|
| Carnivorous Trees (`docs/scenes/53_CarnivorousTrees.md`) | dismount, then event battle `$0A` |
| Saving Kyra (`docs/scenes/54_SavingKyra.md`) | vehicle branch rebuilds party, then event battle `$0A` |
| Eclipse Torch (`docs/scenes/56_EclipseTorchUsed.md`) | dismount before its presentation; no battle |

The generic scene battle setup does not independently clear `Vehicle_Index`.
If an event caller leaves the selector mounted, retail's common battle setup
therefore takes the one-fighter vehicle branch; event battle background
selection still has priority. The ordinary retail scene records above choose
to dismount where their authored behavior requires it. The runtime boss/event
bridge follows the same rule: `start_vehicle` is selected when the scene enters
battle with a mounted vehicle, and the vehicle remains the sole party fighter.

The oracle fixture below enters that common battle path while mounted. It is
not evidence that a natural story scene skips its explicit dismount; it proves
the mounted entry surface itself.

## Per-map vehicle palettes

The vehicle field object writes sprite palette selector `$60`, which is CRAM
line 3. The map loader's `Pal_Init`/`Palette_Line_3` data supplies that line;
the vehicle art is not using the map's line 1 or line 2 palette. The additive
pack extraction keys the 16 vehicle colors from each map palette's line 3 and
emits `VehiclePaletteVariant` records. Across the 361 real emitted maps there
are 14 distinct line-3 palettes:

```text
variant: map count
0: 234, 1: 16, 2: 3, 3: 1, 4: 20, 5: 6, 6: 46,
7: 4, 8: 1, 9: 5, 10: 5, 11: 3, 12: 10, 13: 7
```

`GameData::vehicle_sheet_for_map` resolves the map-specific three-sheet set,
falling back to the base selector sheet only for filtered/older packs. Godot
(`rust/psiv-godot/src/field_canvas.rs`) uploads the field through
`psiv_frame::field::FieldCanvas`, sharing the vehicle sheet, frame, placement
and visibility model in `psiv_frame::sprites`. A mounted battle shows the machine's panel ([mounted windows](../battle/BATTLE_COMMAND_UI.md#mounted-windows-857)). Field sheets
read their line-3 indices through the live CRAM path
([palette state](../scenes/SCENE_PRESENTATION.md#cram-state)); the baked variant
is the fallback when no live palette is available. Boarding's counted palette
copy replaces that line before the vehicle body is exposed. The palette
counts are disassembly/data-backed extraction results; tape 29 is a movement
and entry oracle, not a CRAM-capture tape.

### Native palette fixture

`tools/native/native_vehicle_palette.gd` mounts a Land Rover in the existing
Anger Tower `$99` fixture, where the tone holds line 2. This is an injected
rendering fixture, not a campaign route or an original-game comparison. It
queries the live `FieldCanvas` placement and full selected sheet through
`Field.debug_field_palette_sprite("vehicle", -1)` (`PSIV_DEBUG_ROUTE=1`, backed
by `FieldCanvas::inspect_sprite` without `Sprite2D` child scanning), captures
the vehicle's full sheet, active frame and 1280×800 viewport before and during
the tone, and requires live CRAM, live line 3 on every opaque sheet pixel, a
changed line 3, unchanged line 2, an unchanged alpha channel, a stationary
placement and matching unoccluded pixels in the captured viewport that change
with line 3. `rust/psiv-native-verify/tests/vehicle_palette_driver.rs` runs it
against a single-canvas stub game and faults each check in turn (held line 2,
unchanged line 3, alpha, movement, stale viewport upload and wrong CRAM line);
the wrong-line colour rule is also covered in `psiv-data`'s colour tests and
`psiv-frame`'s `field_canvas` inspection tests.

From the repository root, with the extension and local pack built:

```bash
mkdir -p build/vehicle-palette/saves
PSIV_DEBUG_EVENT=0x99 PSIV_DEBUG_VEHICLE_INDEX=1 PSIV_DEBUG_ROUTE=1 \
PSIV_DEBUG_AUTOCLOSE_SCENE=1 PSIV_DEBUG_RETAIL_PACE=1 \
PSIV_SAVE_DIR="$PWD/build/vehicle-palette/saves" \
PSIV_VEHICLE_OUTPUT="$PWD/build/vehicle-palette" \
python3 tools/heavy_lock.py run --class godot -- xvfb-run -a \
python3 tools/godot.py run -- --rendering-driver opengl3 --fixed-fps 60 \
  --audio-driver Dummy --script "$PWD/tools/native/native_vehicle_palette.gd"
```

## Motavia battle backgrounds, on foot and mounted

`Battle_SetupBackground` (`ps4.asm:10124`) chooses in this order:

1. `EventBattleBGIndexes`, 27 entries, when `Event_Battle_Index` is active;
2. `Battle_BackgroundIndexes`, 416 entries indexed by `Field_Map_Index`;
3. on Motavia map `0`, `Mota_Battle_BG_Index`, which `FieldRoutine_Battle`
   (`ps4.asm:117936-117944`) stores from the chunk under `Character_1`
   through `GetMotaBattleBGIndex` (`ps4.asm:118165`).

The same rule serves a battle on foot and a mounted one. The runtime owns it
(`Runtime::battle_background`, over `psiv_data::BattleBackgrounds`); the
Godot stage only draws the index it is given.

`MotaBattleBGIndexes` is 214 bytes, `$0586EC..$0587C2`, not the 42 the
disassembly lists under its label (#40). `GetMotaBattleBGIndex` indexes it
with the whole chunk byte and no bound, and the bytes after the 42nd carry on
in the same 0-4 range under `loc_58716` and `loc_5874C`: two names that exist
only because two `bcc.w` in `loc_584EE` (at `$58514` and `$5854A`) target
addresses inside the table. The data ends where `FieldRoutine_Interaction`'s
`bra.w` begins. Motavia's chunk ids run to 210, and a third of its walkable
cells sit on chunks 42 and up; a 42-byte table put every battle there on
background 0, and gave a mounted battle on them the default vehicle group
`$8` where `Battle_SetupEnemyData` reads `$9` or `$A` from the same index
(`ps4.asm:11829-11838`). The pack loader refuses a pack whose table is not 214
long.

Oracle tape 31's natural Motavia battle (f93785, leader at x 1296, y 1408,
chunk 41) draws the beach, and the same battle with the leader moved to x 2320
at f93786 (chunk 184, a fixture write) draws the grass. Rows 0-39 of both
retail frames at f94000 match the pack's MotaBeach and MotaGrass images pixel
for pixel; `rust/psiv-runtime/tests/battle_background.rs` selects the same two
backgrounds at those positions.

`GetMotaBattleBGIndex` stores index+1 and reserves zero for background zero;
the runtime subtracts that bias. `rust/psiv-pack/src/battle/art/mod.rs` extracts all
32 composite battle backgrounds and emits the three selection tables into
`runtime-pack/battle/art/backgrounds.json`. Mounted maps use the ordinary field
table when it has an entry. A mounted debug/map path whose field entry is
`$FF` falls back to the Mota table by its chunk; a chunk past the table takes
background 0. That is what closes the former `no asset for map 0x013` failure
for the Piata Academy F1 fixture without claiming that an indoor chunk is
Motavia terrain. Event battles still win over both terrain paths.

The raw chunk grid is emitted per map as `vehicle_battle` in each map JSON.
The runtime keeps a variant's grid when an active layout replacement supplies
one and otherwise uses the base grid. This matters for mounted entry after a
map effect: a render-only variant must not erase the battle-background lookup.

## Oracle tape and verification

`oracle/tapes/29_vehicle_land_rover_probe.tape` is the vehicle tape. It boots
retail through the normal title and field path, then uses the documented
`--ram-patch` fixture boundary to load Motavia, set the principal-confession
flag that prevents the retail Piata re-entry branch, and place a Land Rover in
clear field state. The tape itself then holds movement input, probes dismount,
acknowledges the refusal window and leaves a frame for the mounted battle
fixture. The full replay command and patch provenance are in
[tape 29, below](#tape-29-the-mounted-fixture).

The pinned replay produced these checks:

| Tape/frame | Observation |
|---|---|
| `29 / 7200` | mounted Land Rover, selector `1`, position `(2336,512)`, standing collision `0` |
| `29 / 7201` | right input begins the 32-pixel step at `+4 px`, confirming 4 px/frame |
| `29 / 7300` | vehicle stops at the solid boundary instead of crossing it |
| `29 / 7605` | fixture moves the anchor over raw standing `9`; selector remains mounted |
| `29 / 7726` | dumped retail frame visibly says `Cannot get off!` |
| `29 / 7830` | explicit fixture enters `FieldRoutine_Battle` while selector remains `1` |
| `29 / 7850` | retail RAM is in battle game mode with the mounted vehicle fighter |
| `29 / 7900` | battle setup has three enemies and vehicle selector `1` |

A second replay of the same tape without the bad-terrain patch dismounts
successfully by frame `8125`, proving the zero-standing-cell success side as
well as the refusal side. The mounted battle entry is intentionally a
documented fixture after the ordinary mounted field path; it does not claim a
natural random encounter happened at a chosen frame.

## Verification status

Headless debug boots (`tools/godot.py` resolves the Godot executable, as the
[development guide](../DEVELOPMENT.md#launch-the-native-game) says; the binary
exits successfully and reaches the field/battle surface):

```sh
env PSIV_DEBUG_VEHICLE=2 PSIV_DEBUG_VEHICLE_BATTLE=0x88 \
  python3 tools/godot.py run -- --headless --audio-driver Dummy \
  --quit-after 120
env PSIV_DEBUG_VEHICLE=3 PSIV_DEBUG_VEHICLE_BATTLE=0x88 \
  python3 tools/godot.py run -- --headless --audio-driver Dummy \
  --quit-after 120
```

For visual integration, run the same command under
`xvfb-run -a ... --display-driver x11` when the host permits X11 ownership.
This sandbox does not permit the Xvfb server to own `/tmp/.X11-unix`, so the
headless receipts are the integration proof available here.

Implemented and tested:

- all three selector profiles, masks, 32-pixel movement timing and footprint;
- Ice Digger snow/ice and Hydrofoil water masks, including Hydrofoil's 8 px/frame speed;
- menu/story mount and raw-zero dismount refusal/success;
- boarding from the ITEM menu: `ItemActionPtrs`, the terrain's
  `VehicleBoardingFlags` row, the three boarding events, the cartridge's own
  refusal lines, and the "consumed" branch for an item outside the table;
- the map-load rule: a warp parks the machine, a scene's `LoadMap` keeps it
  only on bit 3, and the battle return keeps it (bit 0);
- saved vehicle battle member, skill mask/use overlay and use decrement;
- mounted random/event battle party swap and `$96` music;
- 14 map-specific CRAM-line-3 vehicle palette variants;
- 27 event, 416 field-map and 42 Mota background indexes plus all 32 assets;
- oracle tape 29's mounted movement, dismount refusal, successful dismount and mounted entry fixture.

Test coverage of the two rules above:

- `rust/psiv-runtime/tests/session_menu_scenes.rs`, pads only: boarding the
  Land Rover on Motavia and watching the Machine Center's doorway park it,
  the in-town refusal ("Can't get on it here!"), Motavia water allowing the
  Hydrofoil and refusing the Land Rover, a Dagger closing the menu without a
  scene, `Cutscene_Dorin`'s `SetMapLoadFlags` bit 3 keeping a mounted party
  through its own `LoadMap`, and the Aiedo inn's rest (bill priced and party
  recovered before the scene, charged after it, `EventFlag_GirlsCaught` set);
- `rust/psiv-runtime/src/field_entry_tests.rs`, both routines' flag tests and
  the byte each consumes;
- `rust/psiv-core/src/vehicle.rs`, the `VehicleBoardingFlags` rows.

The campaign route's `ladea-tower-rune` chapter is the end-to-end receipt: the
Land Rover drives to the Ladea Tower, the warp parks it, and the route's
`expect {"map": 140, "vehicle": 0}` now holds *because of the load*, not
because of an explicit dismount.

Still open:

1. The natural story legs are the campaign route's: `machine-center-control-key`
   receives the Land Rover and `ladea-tower-rune` drives it to the tower;
   `dezolis-ice-digger` boards the Ice Digger
   (`rust/psiv-campaign/routes/main.json`). The Hydrofoil's leg comes after
   Dark Force 2; the route's later chapters carry it and replay through the
   Ending. Tape 29 remains the oracle fixture for mounted movement, dismount
   refusal and mounted battle entry.
2. The map item (`ItemAction_Map`, `$8C`) opens the overworld map screen
   (`FieldRoutine_WorldMap`, `ps4.asm:136977-137245`, #122) on Motavia and
   Dezolis, showing the decoded terrain overview with a blinking party marker
   and 2 px/frame D-pad scrolling (horizontal-only on Dezolis).

Ownership remains split cleanly: core movement and battle-member rules are in
`rust/psiv-core/src/vehicle.rs`, mutable field/battle bridges in
`rust/psiv-runtime/src/vehicle.rs` and `boss_battles.rs`, Godot vehicle/battle
presentation in the runtime vehicle and battle modules, and additive extraction
in `rust/psiv-pack/src/sprites/emit.rs` and `rust/psiv-pack/src/battle/art/mod.rs`. No scene
runner, dialogue system, enemy animation code or save layout was changed for
this slice. `title.rs` is touched only by the separate ERASE DATA closure.

## Vehicle tapes 29 and 31

Measured with the [oracle](../../oracle/README.md).

### Tape 29: the mounted fixture

Tape 29 uses the same fixture discipline for the mounted field and battle
surface. The first patch starts the normal Motavia map loader and sets
`EventFlag_PrincipalConfession` (`$FFFFF101:08`) so the retail
`RunEvent_ReenterPiata` startup branch does not immediately redirect the test.
The map loader settles normally. At frame 7200 the fixture then installs the
Land Rover selector and object state at a clear Motavia anchor. At frame 7605
it moves that anchor over raw standing collision `9`, producing the real retail
`Cannot get off!` window. At frame 7830 the fixture enters the common
`FieldRoutine_Battle` path while the selector is still mounted; that last write
is an entry-surface probe, not a claim that a natural random encounter happened
at that exact frame.

```sh
oracle/bin/psiv_oracle \
    --core oracle/core/genesis_plus_gx_libretro.so \
    --rom  "Phantasy Star IV (USA).md" \
    --map  oracle/ram_map.tsv \
    --tape oracle/tapes/29_vehicle_land_rover_probe.tape \
    --groups core,pos,collision,vehicle,battle \
    --out /tmp/vehicle29-mounted-battle.csv \
    --ram-patch 7000:FFFFEC28:0000 \
    --ram-patch 7000:FFFFEC2A:FFFF \
    --ram-patch 7000:FFFFEF00:0008 \
    --ram-patch 7000:FFFFF400:0000 \
    --ram-patch 7000:FFFFECA8:FFFF \
    --ram-patch 7000:FFFFF101:08 \
    --ram-patch 7000:FFFFEC44:0000 \
    --ram-patch 7000:FFFFEC46:0000 \
    --ram-patch 7000:FFFFEC48:0124 \
    --ram-patch 7000:FFFFEC4A:0040 \
    --ram-patch 7200:FFFFEC20:0000 \
    --ram-patch 7200:FFFFF43C:0001 \
    --ram-patch 7200:FFFFC000:00B0 \
    --ram-patch 7200:FFFFC030:0920 \
    --ram-patch 7200:FFFFC032:0000 \
    --ram-patch 7200:FFFFC034:0200 \
    --ram-patch 7200:FFFFC036:0000 \
    --ram-patch 7200:FFFFC038:0920 \
    --ram-patch 7200:FFFFC03A:0200 \
    --ram-patch 7605:FFFFC030:0940 \
    --ram-patch 7605:FFFFC034:0480 \
    --ram-patch 7605:FFFFC038:0940 \
    --ram-patch 7605:FFFFC03A:0480 \
    --ram-patch 7830:FFFFEC20:0014 \
    --dump-frames 7605,7726,7830,7900 \
    --dump-frames-dir /tmp/psiv-vehicle29-oracle
```

In the replay the mounted Land Rover advances four pixels a frame (an
eight-frame 32-pixel step), stops at the solid boundary, reads the retail
`Cannot get off!` window on raw collision `9` (frame 7726), and enters battle
with the vehicle fighter selected (frames 7830-7900).

A replay with the frame-7605 bad-terrain patches omitted dismounts by frame
8125. That is the success-side check for the same retail `Event_GettingOffVehicle`
path; the refusal and success cases are not inferred from the clone.

### Driving animation

A moving Land Rover starts on mapping 1. `FieldObj_VehicleMove` ($0478CA)
sets the mapping index to zero and duration to one when stopped or blocked
($04793C and $047982). `FieldObj_Animate` ($044728) consumes that last tick.
When movement begins the countdown underflows, advancing the index. The
right-facing entries at $048250 in the Land Rover table ($047EF4) each last
five ticks. A step already in progress bypasses the rest check, including
the tick on which the machine lands.

On tape 29, frame 7200 is idle. Frames 7201–7232 show four eight-tick steps
on a continuous ten-tick cycle. The final landing still uses mapping 1.
The blocked tick at 7233 resets it. The displayed change follows one VInt
later. Additional runs with the same setup verified a mid-step release and
a held turn. These are checks of the movement clock on a patched mount.
They do not establish natural boarding or a pixel match for a mounted
vehicle. The Ice Digger and Hydrofoil share the movement routine and use
their own packed mapping lists.

### Tape 31: natural input

`oracle/tapes/31_natural_land_rover.tape` is the natural-input companion to
tape 29: scheduled joypad inputs from power-on, with no RAM patches, save-state
loads or fixture writes. It reaches the Piata inn, the Zema/Igglanova sequence,
Birth Valley B1 and the real `Cutscene_ProfHolt` completion, then returns to
Motavia (131,130 frames; canonical log `oracle/logs/31_natural_land_rover.csv`).
It stops before `GettingLandRover`, so tape 29 remains the fixture for mounted
movement, dismount refusal and mounted encounters. The clone-side `psiv-replay`
check starts at its `await_control` mark (frame 6,539).

```sh
oracle/bin/psiv_oracle \
    --core oracle/core/genesis_plus_gx_libretro.so \
    --rom  "Phantasy Star IV (USA).md" \
    --map  oracle/ram_map.tsv \
    --tape oracle/tapes/31_natural_land_rover.tape \
    --groups core,pos,collision,party,battle,flags,chars,vehicle \
    --out oracle/logs/31_natural_land_rover.csv
```
