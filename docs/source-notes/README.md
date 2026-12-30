# Source / provenance notes

The extractor is grounded against the US retail ROM (SHA-256
`511f35cc11f88316f8b8940e28ab298bd75a4da193672a80172884d6eb913b6a`) and the
public `ps4disasm` work. What the repository holds from the game, and what stays
local, is listed in the [README](../../README.md#license-and-third-party-code).

## Topic files

The detailed records live in the topic files below: the ledger index's pointers
to "the record below" mean the topic file whose scope covers it. Add a new note
to the topic file whose scope fits, and add a topic file when none fits; this
index lists every topic file.

| File | Scope | Where new notes go |
| --- | --- | --- |
| [formats.md](formats.md) | The two font encodings, Kosinski/Nemesis/Enigma decompression, palettes, plane mappings, map records, layouts and collision | A new format rule, or a correction to a decoder's proven behaviour |
| [oracle-methodology.md](oracle-methodology.md) | How the graphics and battle-formation decoders are pinned against the ROM | A new oracle technique or a changed acceptance criterion |
| [disassembly-discrepancies.md](disassembly-discrepancies.md) | Where the fork's annotations and the retail bytes disagree, and the dated retail-bug chronology | A dated record, correction or retraction |
| [battle-enemy-abilities.md](battle-enemy-abilities.md) | Enemy damage skills, their targeting arms and measured routes | A dated enemy-ability record |
| [battle-party.md](battle-party.md) | Party actions, items, rewards, battle entry/exit and the attack passes | A dated party or battle-flow record |
| [saved-char-id-mem.md](saved-char-id-mem.md) | The `Saved_Char_ID_Mem` party bridge: retail's work-RAM window, the boot clear, and the native save field that fixes it | A new observation or a changed deviation |

## Retail bug ledger index

The numbered index follows the ledger numbering established in the commit
history. It has **13 entries** as of 2026-09-12. The detailed records below are
deliberately chronological and retain their corrections, retractions, and
superseded interpretations; this index is only a map, not a replacement for
that evidence. Classifications are kept explicit: a retail finding is not
quietly promoted to a confirmed cartridge bug, and a candidate is not counted
as one.

1. **RETAIL FINDING / ROM bug — formation `0x177`.** The record declares four
   enemies but contains three enemy/position pairs; the retail source carries
   the same inconsistency.
2. **RETAIL CARTRIDGE BUG — `GetChunkAndCollision`.** The routine uses the
   opposite plane's row stride; the defect is dormant while retail plane widths
   agree.
3. **RETAIL CARTRIDGE BUG — `Battle_EnemyFormationIndexes`.** The table is 416
   bytes for a 417-map space; `AirCastleSpace` reads past it, with the related
   unused `ValleyMazeUnused` encounter footgun recorded in the same entry.
4. **RETAIL FINDING / stray build data — `InnerSanctuary_B1`.** One BG cell
   names chunk `$FF` although the map loads only 128 chunks.
5. **RETAIL CARTRIDGE BUG — `ClimCenter_F2`.** Its BG layout points at the
   wrong, smaller map buffer, leaving 1,280 cells dependent on stale layout RAM.
6. **RETAIL CARTRIDGE BUG — world-map viewer.** The viewer starts 64 bytes
   before the planet page data and renders the pointer table as terrain.
   The port's `FieldRoutine_WorldMap` extractor (`rust/psiv-pack/src/travel/world_map.rs`,
   #122) deliberately dereferences the strip pointer tables (`$10BE02` / `$1175C4`)
   so Motavia (256x256) and Dezolis (256x128) render cleanly with a party marker.
7. **RETAIL CARTRIDGE BUG — `Battle_ProcessRUN`.** It passes an uninitialised
   critical threshold to `Battle_CalculateChances`; the sign-only caller makes
   the result dormant in retail.
8. **RETAIL CARTRIDGE BUG — BLACK WAVE effect `$2C`.** The effect is beyond the
   dispatch table; the later Zio3 correction leaves whether the scripted fight
   reaches the crash path unsettled.
9. **RETAIL CARTRIDGE BUG — Wren Charge pose.** Decompression writes 42 words
   into a 36-word plane buffer and spills six into the next party slot.
10. **RETAIL CARTRIDGE BUG — `Battle_BackgroundIndexes`.** A second 416-byte
    table serves the 417-map id space and reads past its end at `0x1A0`.
11. **RETAIL CARTRIDGE BUG — basement repeatable un-looter.** The historical
    consequence is marked retracted by the final flag model; the measured
    set/clear/respawn cycle remains in the detailed record.
12. **RETAIL CARTRIDGE BUG — `Battle_OrderTurns`.** The max-agility scan reads
    ten words from a nine-entry table and consumes one word past its end.
13. **RETAIL CARTRIDGE BUG — VISION reads the caster's name as its power.**
    Stat selector zero addresses the first encoded name byte. The native
    implementation preserves Hahn's normal +8 dexterity without depending
    on his name; see the measured record below.

### Other classified records in the chronology

- **RETAIL FINDING — FLAG MODEL FINAL.** Retail has four flag banks; `$F120`
  is the shared chest/extended-event bank, `$F140` is temp, and `$F156` is
  fiction. This is the current flag model and supersedes the earlier chain.
- **CANDIDATE RETAIL BUG — `TempEveFlag_BioPlantAlarm`.** The earlier alias
  interpretation is superseded by FLAG MODEL FINAL; the historical candidate
  remains visible below.
- **CANDIDATE RETAIL BUG — invisible Academy Basement blockers.** The port
  treats invisible no-dialogue blockers as solid and silent; hardware
  confirmation remains pending.
- **DEVIATION — `Event_AngerTowerAlys` (`$62`) op 8, the leader's facing.**
  The cartridge writes Chaz's `facing_dir` raw (`move.w #0, $6(a4)` at
  `$071558`) and does not call `Event_UpdateObjFacing`, so his sprite is not
  refreshed; the port records it as `SceneOp::Face` down, which also turns
  the sprite. Nothing shows it: battle `$18` starts on the same frame and the
  field is rebuilt after it. Record [114](../scenes/114_AngerTowerAlys.md).

## Deliberate fixes to retail battle bugs

The owner's battle ruling (2026-08-15) fixes bugs that are plainly
unintended, under the rule in
[RUNTIME_DESIGN.md](../RUNTIME_DESIGN.md#fidelity-and-original-bugs). The
retail behaviour of each is in the `bugfixes=1` table of
[BATTLE_RULES.md](../battle/BATTLE_RULES.md#fork-contamination)
(`ps4.asm` line numbers there); the port takes the fixed branch:

- the level-99 pointer desync in the results loop (`ps4.asm:5926`);
- the shield-element read: a shield's element is applied as a weapon's
  (`ps4.asm:3822`, `3913`);
- the stat lag after a level-up: `UpdateCharModStats` is not re-run
  (`ps4.asm:6119`);
- the Defend and physical-resistance armour clobber of `physical_prop`
  (`ps4.asm:6368`, `9835`, `11287`);
- Telepipe and Escapipe consumed in battle (`ps4.asm:16109`);
- an ability effect id past the end of `AbilityEffectsOffs` (Zio3's `$2C`),
  rejected when the pack loads instead of dispatched.

The stat lag and the clobber are measured on hardware (tapes 10 and 14): Chaz
levels to 2, strength goes 8 to 9 and `atk_pow` stays 18 across 600 frames;
Defend rewrites `physical_prop`'s high byte 2 to 1 for the round. Quirks that
read as design stay faithful: the cure spells that also restore
agility and dexterity, and enemy paralysis clearing each turn.

## Other recorded deviations

- **Title handoff.** The client releases the title art on entering the
  field. It opens a black cover over the field using the eight steps of
  tape 01's closing window and lets the remaining ten frames elapse
  without the title-image fade. See the [timing and scope](../field/TRANSITIONS_DECODED.md#game-start-screen-wipe).

- **Opt-in alternate battle RNG modes (`Fair` and `Seeded`).** On the cartridge,
  every battle roll draws from `UpdateRNGSeed2` (`$04239E`) over the shared
  `Lcg41` (`UpdateRNGSeed`, `ps4.asm:86066-86092`), implemented in
  [`rust/psiv-core/src/battle/rng.rs`](../../rust/psiv-core/src/battle/rng.rs)
  as `BattleRngMode::RetailFeel` (`Rng2` / `RoundRng`). When a player explicitly
  selects an alternate mode via `F1` Options or `settings.json`
  (`gameplay.battle_rng_mode`), `Runtime::set_battle_rng`
  ([`rust/psiv-runtime/src/lib.rs`](../../rust/psiv-runtime/src/lib.rs))
  substitutes a non-cartridge roll source (`select_battle_rolls`):
  - **`BattleRngMode::Fair` (`FairRng`):** draws each eight-roll bag from three
    independent Fisher-Yates shuffle bags backed by a private `Lcg41` aligned
    directly to the bit bands masked by battle formulas: bits `0..=2` (`0..=7`
    for `& 7` damage/ability draws, `& 3`, and `& 1`), bits `3..=5` (`0..=7`
    octiles inside `& 0x3F` hit/crit/escape/ambush checks), and bits `6..=7`
    (`0..=3` twice per bag for `& 0x7F` / `& 0xFF` checks), with bits `8..=15`
    from `Lcg41` and one step per action beat.
  - **`BattleRngMode::Seeded(seed)` (`SeededRng`):** draws from an independent
    fixed-seed `Lcg41` isolated from field frames, `Main_Frame_Count`, and the
    H/V counter so battle rolls stay reproducible from `gameplay.battle_rng_seed`.
  - **Scope:** strictly opt-in; default retail play (`RetailFeel`), oracle
    replays, and verification-neutral runs always use the cartridge model.

- **A mounted battle draws the machine's damage at the on-foot party cell.**
  With `Vehicle_Index` set, `Fighter_OpenDamageWindow` (`ps4.asm:3587`) asks
  `loc_29B4` (`ps4.asm:4180`) for the block's cell, and while an enemy acts
  (`$FFFF4142` above 5) it answers `loc_29E8` (`ps4.asm:4199`): `$FFFF87A4`,
  row 15 column 18, over the machine's panel, whoever the target is. The
  port's view names only the target, so `rust/psiv-frame/src/battle/draw.rs`
  draws a hit on the machine where an on-foot hit on fighter 1 goes, row 18
  column 17 (`PARTY_DAMAGE_Y`, `PARTY_COLUMNS`), and an enemy's hit on an
  enemy over that enemy. The panel itself, its HP readout and the narration
  windows six rows up are the cartridge's
  ([the mounted windows](../battle/BATTLE_COMMAND_UI.md#mounted-windows-857)).

- **A mounted battle's panel lights hold still.** In a mounted battle the
  cartridge's palette object `$28` (`Battle_PaletteObjsOffs`, `ps4.asm:69065`;
  `loc_362BC`, `ps4.asm:70026`) cycles CRAM line 3's indices 6 to 11 through
  its own colours, so the panel's lights blink and chase: tape 29's mounted
  battle shows those indices changing from frame to frame (RAM dumps at
  frames 8229 to 9440) while `Palette_Table_Buffer_2` keeps `loc_7634`'s
  table. The port draws the panel, and the mounted windows, in that table's
  colours alone (`rust/psiv-frame/src/battle/vehicle_panel.rs`).

- **A key-item handover with an empty bag writes nothing.** The story scenes
  that take a key item (`SceneOp::RemoveItem`: the Control Key, the Eclipse
  Torch twice, the Alshline and the Canceller, `ps4.asm:147487`, `150185`,
  `153846`, `156427`, `157085`) run `GetItem`, `clr.b (a0)` and
  `ReorderInventory` without testing the lookup. With no item held at all,
  `GetItem` (`ps4.asm:121975`) returns before loading `a0`, so the cartridge
  clears whatever byte the caller's stale `a0` names. `Inventory::take_unchecked`
  clears nothing in that case. Every other miss is matched, including the one
  behind a battle hole, which clears the first item past `GetItem`'s window
  ([#297](https://github.com/TusanHomichi/PSIV/issues/297)).

- **Conveyor follower walk-freeze timing uses committed cells.** For every
  follower slot (1 through 4), all four conveyor events (`$1D` down, `$1E` up,
  `$1F` right and `$20` left) retain the same approximation:
  `SceneRunner::freeze_belt_riders` probes `PixelPos::from_cell(actor.cell)`
  with the standing-point y offset, discarding the in-progress movement
  offset. Retail's follower loop (`loc_6CEB6`, with the down routine's status
  bit write at `$06CEEA`) uses `GetChunkAndCollision` on the live pixel
  position instead. Entering a belt to the left or up can therefore freeze
  the follower later, when its cell commits, rather than when its pixel first
  crosses the chunk boundary. Once set, the freeze lasts until the carry
  ends. This is a retained timing deviation, not pixel-accurate parity;
  the leader's immediate freeze is separate. See
  [the walk freeze](../field/PLATFORMS_AND_BELTS.md#the-walk-freeze) and
  [#99](https://github.com/TusanHomichi/PSIV/issues/99).

- **Zoran Bult strike-only choreography (enemy `$0A`).** Ordinary runtime
  attacks and the certification fixture use the same limited strike lifecycle:
  entering the sixteen-frame attack immediately selects overlay piece 0's
  frame 2, retaining its current idle timer, rather than waiting for that frame
  as USA `BattleObj_ZoranBultAtk` does (`$01528A..$0152C2`). The port releases
  that freeze and restores the displaced target to its party seat when the
  visible attack expires; retail retains the freeze through the target's
  damage wait and restores the target through its reaction/recovery routine.
  This is a deliberate incomplete presentation path, not full-sequence parity.
  The [strike explanation](../battle/BATTLE_COMMAND_UI.md#mid-round-attack-52)
  and [#421](https://github.com/TusanHomichi/PSIV/issues/421) own the remaining
  windup, freeze-release and target displacement/restoration work.

- **Reroll loops stop after 64 draws.** Three retail loops draw until the
  masked value is usable and have no bound: `Enemy_Attack`'s ability-index
  reroll (`loc_CFE6`, `ps4.asm:19146`), the random-enemy pick `loc_25100`
  (`ps4.asm:48980`) and `CalcHealingValue`'s repeat rejection
  (`ps4.asm:138879`). The port stops each after `REROLL_BOUND` (64) draws
  (`rust/psiv-core/src/battle/rng.rs`) and takes that site's fallback, so a
  generator stuck on one value cannot hang a battle turn or a field heal:
  `ai::choose_ability` keeps the last index drawn, `enemy_effect`'s
  random-enemy pick goes on to the effect, and `field_healing` accepts the
  repeated value. The real generators settle long before 64 draws.

- **N-Spher's death pass rolls only for living enemies.** Retail's pass
  (`loc_5F5C`, `ps4.asm:8757-8785`) walks all four enemy slots without
  testing whether they hold a fighter and calls `Battle_CalculateChances` for
  each. On a landed chance it reloads `a0`, its slot pointer, with
  `Battle_Ability_Effects` (`ps4.asm:8776`), so the slots after it read their
  stats through the wrong table. The port rolls the death chance once for each
  living enemy and does not model the clobber
  (`rust/psiv-core/src/battle/vehicle_skill.rs`).

- **`Cutscene_Elsydeon`'s two inline pages close at the button (#414).** The
  scene reopens its saved text twice through its own window code (`popdlg`,
  `Window_Create`, `RunText`, a button wait at `$078740` and `$07892A`) and
  leaves each window on screen until the next `Window_Destroy`, a few panels
  and up to 400 frames later. The port runs them through the
  `Event_GetAndRunDialogue3` window, which closes when the page is
  dismissed; the scene's dialogue windows are not modelled apart from their
  routines' exits ([83_Elsydeon.md](../scenes/83_Elsydeon.md)).
- **The staff roll's fade out stops at `u16::MAX` frames (#638).**
  `loc_79C8E` (`$079C8E..$079CAD`) subtracts `$222` from
  `Palette_Table_Buffer+$5E` until the result is zero. From an odd word it
  never is, and the cartridge spins there. The port cuts the loop after
  65,535 frames and the scene continues. The ending reaches the loop with
  `$0EEE`, which ends after six stores
  ([89_Ending.md](../scenes/89_Ending.md#palette-state-and-the-remaining-drawing-gaps)).
- **The display comes on when a scene ends (#653).** The runtime keeps VDP
  register 1's display bit (`CramView::display`): a whole-palette fade-out's
  `ClearSpriteTableBuf` clears it and `VDP_EnableDisplay` sets it
  ([SCENE_PRESENTATION.md](../scenes/SCENE_PRESENTATION.md#cram-state)). The
  port also sets it when a scene hands control back (`Runtime::end_scene`);
  the Aiedo inn's resume clears it again on that tick and sets it only after
  its sixty-frame hold and `Pal_FadeIn`'s display wait.
  Retail does not: `Event_GirlsSneakingOut` fades out and hands
  `FieldRoutine_Shop` the dark display (`ps4.asm:146993-147044`). The guardian
  events (`Event_DeVarsDefeated`, `Event_SaLewsDefeated`) keep the display lit
  across their two-stage `Pal_IncreaseTone` / `loc_58666` loops (#574).
  `scenes::dark_display` lists every scene
  that ends dark and fails on a window drawn dark. A field load sets the bit
  at the load, where `Pal_FadeIn` sets it after its first frame; the shell's
  cover draws that frame black either way. The dialogue windows' own
  `Event_GetAndRunDialogue5` / `Event_RunDialogue5` fade now runs on CRAM
  before the scene returns ([dialogue close](../scenes/SCENE_DIALOGUE.md#field-entrance-and-panel-cleanup));
  Alshline's map reload and Igglanova construction remain dark until its
  `VDP_EnableDisplay` at `$074494` (#670).
- **The Aiedo inn's fade-in after its scene counts the 60-frame loop only.**
  After `Event_GirlsSneakingOut` the inn draws the bill's window
  (`Window_Draw`, whose box opens over frames as `loc_686BC` steps), waits 60
  frames of `DMAPlane_A_VInt`, and runs `Pal_FadeIn` on the palette it kept
  (`ps4.asm:136436-136453`). The runtime (`Cram::inn_resume_fade_in`) starts
  the 60 frames when the scene ends, without the window's frames, and the
  native window takes input from its first frame where the cartridge's
  `RunText` waits for the fade. The ordinary night's own fade-out and fade-in
  are not modelled at all.
- **`Event_ReFaze` and defeated-guardian object-slot writes (#574).**
  `Event_ReFaze` (`$07157A..$071759`), `Event_DeVarsDefeated`
  (`$07175A..$071821`) and `Event_SaLewsDefeated` (`$071822..$0718E5`) now run
  their exact US `DoMapUpdateLoop`, `DoMainUpdatesLoop`, `Pal_IncreaseTone`
  (with per-frame lines 0–1 and `Pal_Init_Line_3` holds), `loc_58666`,
  `Pal_VariableFadeOut_Lines_1_2` and `Pal_VariableFadeToPal2` sequences.
  Three direct field-object RAM writes inside those scenes stay omitted in
  favor of existing runtime mechanisms: `Event_ReFaze`'s `$0716DC` (YES arm)
  and `$07173C` (NO arm) clear of temporary slot `$FFFFC340` (object `$2C0` is
  a timed `ObjectAnimation` record in `psiv-frame` rather than a map NPC), and
  `Event_DeVarsDefeated` `$0717CC..$0717F5` / `Event_SaLewsDefeated`
  `$071894..$0718B9` clears of `$FFFFC300..$FFFFC400` and `$00A0` chest-slot
  writes at `$FFFFC4C0..$FFFFC540` (represented by `ObjectAnimation` metadata
  plus map-effect/flag gating on `$E5`/`$E6`). `Event_ReFaze`'s three
  `Event_UpdateObjFacing` one-frame waits (`$071590`, `$0715A4`, `$0715C6`)
  remain under [#164](https://github.com/TusanHomichi/PSIV/issues/164).
- **`Cutscene_Reunion` static-object wait and omitted Mota Spaceport writes (#576).**
  `Cutscene_Reunion` (`$801F`, `$078A7C..$078D2F`,
  [84_Reunion.md](../scenes/84_Reunion.md)) now preserves the distinct
  non-blocking destination write to `$FFFFC300` (`NPCKyraSpaceport`, slot 0,
  `$078A8E..$078A9D`, `SceneOp::SetActorDest`) and blocks on
  `Event_MoveObjectStatic` (`$05AA46`, call `$078AAA`) for `$FFFFC340`
  (`NPCRajaSpaceport`, slot 1, `SceneOp::MoveObjectStatic`), running
  `Field_UpdateObjects` and `RunMapUpdates` (`SceneUpdatePolicy::MainUpdates`)
  with a static camera until the object reaches `($1F0,$1B0)` (including the
  do-while single pass when already at destination). Three surrounding writes
  in `Cutscene_Reunion` remain deliberate omissions outside #576's motion-loop
  clause: the `$078B00..$078B09` `Field_Objects_Memory` clear (`trap #0`,
  superseded by `LoadMap` recasting on Mota Spaceport `$00BF`), the
  `$078B10..$078B15` `loc_64C1E` world-state helper before `RefreshMap`, and
  the five non-blocking Mota Spaceport NPC destination writes at
  `$078B5A..$078BA9` (`$FFFFC300..$FFFFC400`) preceding `Event_MoveCharacter`
  at `$078BB6` (none of which gate progression, flags, or equipment).
- **`ClearPlaneABuf` and `loc_78ECE` presentation boundaries (#610, #575).**
  `Cutscene_ProfoundDarkness` clears only plane A's buffer (`$078D44`), draws
  the `$1DE03A` picture into `$FFFF8198` (`(96, 24)`, CRAM line 3), places
  the party at five fixed positions (`($A0,$A0)..($C0,$C0)`, facing Up), and
  runs `loc_78ECE` (`$078ECE..$078F3D`, US `revision > 0`): 600
  `VInt_Prepare`-only passes of `MapUpdate_TheEdgePart2_PalLine2` (`$055CDA`),
  `loc_55D78` (`$055D78`), `$0222` flashes on word 0 + `Palette_Line_2`,
  `SFXID_Tandle` (`$CE`) on `d6 == 7`, and `UpdateRNGSeed2` countdown reloads
  on `d6 == 0`, followed by camera reset (`$078E7A..$078E8B`), Black Blood
  music, and one `VInt_Prepare` (`$078E94`). The port now models `loc_78ECE`
  via `PresentationOp::ProfoundDarknessFlashLoop` without running
  `RunMapUpdates` (`MapUpdate_TheEdgePalLine1` stays idle) and surfaces
  `loc_55D78`'s 20-column VSRAM writes and `Camera_Y_Pos_FG` on `MapUpdateView`
  and `Camera` while freezing the sprite camera (`Runtime::sprite_camera`) at
  the pre-loop coordinates because `loc_78ECE` never rebuilds the VDP sprite
  table, while three renderer/hardware details remain deliberate
  omissions: `PresentationOp::ClearPlanes` hides both field planes rather than
  only plane A (`$078D44`), the pre-`DMAPlanes_VInt` `Field_UpdateObjects`
  call at `$078E38` is not stepped separately, and raw VDP register 11
  per-2-cell VSRAM DMA distortion (`$078E44`, `$078E76`, `$055DC0..$055E21`)
  is not raster-warped onto the rendered canvas
  ([87_ProfoundDarkness.md](../scenes/87_ProfoundDarkness.md)).
- **Battle entry and its measured loading profiles (#663, #679).** A scene that sets `Routine_Exit_Flags` bit 3 returns through
  `RunEventBattle` (`ps4.asm:120803`) into `FieldRoutine_Battle2`, whose event
  arm (`loc_58498`) spends fifteen passes on the field: each writes a white
  plane-A band two cells taller, one above and one below rows 13-14, and calls
  `Pal_IncreaseTone`. A `Retained` window (`Event_GetAndRunDialogue2`, `$5ACDC`)
  stays up under it: tape 45 shows the window and portrait untouched on the
  press frame (7800), the band from 7801, the portrait covered by 7805, the
  window by 7812, the screen white by 7814, and the battle mode from 7815.
  The port keeps the last page while the scene runs (both `Retained`
  entries and resumes), draws the runtime's band over it and tones all four
  palette lines through the CRAM model. The portrait is dropped on pass 5
  and the page on pass 12, once their packed rectangles are covered (#665).
  The first-row and first-column discrepancy outside the band came from
  [the host's framing bars](../scenes/SCENE_PRESENTATION.md) (#409).
  `GameMode_LoadBattle` (`ps4.asm:9911`) then holds `$EEE` while it loads the
  stage (7814-7856), fades it in from white a nibble a frame with the planes
  sweeping in (`loc_6B20`, 7857-7870) and only then rolls the opening priority
  (`loc_B62A`, the seed word rotated on 7875). The runtime runs those frames
  (`battle_entry.rs`): the battle starts and rolls on the 76th frame
  after the request, with the seed stepped on the 36 frames the cartridge
  counts, so every event battle's rolls moved with #663. The shell draws the
  hold and the two-plane sweep (#679): `BattleLoadView` submits the scroll,
  uploaded rows and nibble fade; setup precedes the fade and the opening roll
  remains on its own frame. Tape 45's 7863, 7870 and 7873 pairs cover the sweep,
  settled stage and pre-roll lag. Encounters run the same preparation and
  sweep using tape 07's schedule: 63 frames after fire, 37 counted and 26 lag
  ([measurements](../field/TRANSITIONS_DECODED.md#battle-entry-effect)).
  The formation-selection draw remains on the encounter-fire frame instead
  of stage setup (tape 07, 24807); the opening roll still rotates the seed on
  entry's final frame. Stage-load lag remains a measured approximation:
  tape 45's 37 frames for every event battle, tape 07's 23 for every encounter,
  although cartridge decompression depends on the stage.
- **The teleport's teardown drops the native ITEM and TECH windows at once.**
  `DestroyAllWindows` closes every window on the camp's stack in turn
  (`ps4.asm:117527-117543`), and the port closes each window it draws at the
  cartridge's position on that window's own frames. The ITEM and TECH pages
  still draw native windows where the cartridge has the pack's pages,
  USE/LOOK/DSCD, the caster list and the technique pages, on every path that
  reaches the teleport message (TELEPIPE, ESCAPIPE, RYUKA, HINAS). Those native
  windows vanish on the teardown's first step, and the closing rectangles of
  the cartridge records they stand for are not drawn. The frame count is the
  cartridge's either way: the teardown runs on the whole stack. It ends when
  the pages draw those windows from their records
  ([#403](https://github.com/TusanHomichi/PSIV/issues/403)). Recorded in
  [TRAVEL.md](../field/TRAVEL.md#teleport-windows-and-effect).

- **The tree-attack party move leaves no stale destination.**
  `Event_CarnivorousTrees` (`$070826..$070847`) and `Event_SavingKyra`
  (`$07093C..$07095D`) write the leader's Y plus `$20` into each counted party
  object's `curr_y_pos` word (`$34`) and leave `dest_y_pos` (`$3A`) and the
  fraction word (`$36`) as they were, then request the battle. The port's
  `SceneOp::PlacePartyY` puts each member at rest on the new row: a scene actor
  has no destination separate from a walk in progress. Recorded in
  [DIALOGUE_CALLERS.md](../scenes/DIALOGUE_CALLERS.md#the-party-move-in-event_carnivoroustrees-and-event_savingkyra).
- **The Menu-button credits skip is not ported.** `Cutscene_Ending`
  (`ps4.asm:158029-158033`) lets a player holding Menu at the scene's start jump
  to the credits; the port plays the whole ending. Recorded in
  [REVISION_AUDIT.md](../scenes/REVISION_AUDIT.md#recorded-deviation-the-menu-button-credits-skip).
- **The 16 oracle-receipt attack bodies ship no attack frames (#214).** The
  pack used to copy the indexed PNGs rendered from the receipts in
  `oracle/fixtures/battle_animation_remainder.json` as these bodies' attack
  frames. Those frames are not the routines' own art. Compared by pixel index
  (palette ignored), eight bodies (`$D526`, `$D998`, `$DCD2`, `$EFB2`,
  `$F088`, `$FCCA`, `$10C7C`, `$10E7A`) capture one identical frame sequence,
  three (`$E394`, `$F53C`, `$10AB4`) share a second, and `$E2BE` is the first
  sequence with one frame repeated. The shared frames show a humanoid figure
  with slash marks and tiles still missing mid-upload. That figure is most
  likely the targeted party member reacting, not the enemy's attack. The routines
  agree: `EnemyAttack_Prophallus` (`ps4.asm:19613`) only writes three palette
  words and an object routine and jumps to `loc_D200` (`ps4.asm:19395`), and
  after the `EnemyAttackOffs` dispatch the caller starts the target fighter's
  own presentation (`ps4.asm:19174-19184`, `move.w #8, $2(a0)`). The four
  unique sets (`$DE22`, `$E0EC`, `$ECDE`, `$10E38`) come from effect-object
  state machines that stream art and place themselves by target and by the
  ability chosen (`EnemyAttack_ProtectBit`, `ps4.asm:23637`, and
  `BattleObj_ProtectBitAtk`, `ps4.asm:30592`), which a static render does not
  reproduce. All 16 bodies therefore stay `deferred` in
  `battle/art/enemy_attacks.json` with no frames, and the native renderer keeps its
  body-flash fallback for them. Affected enemy ids: 4, 7, 14-16, 27-29, 56-58,
  78, 79, 91, 92, 96-101, 114-119, 121, 127, 128, 132, 151. The receipts and
  PNGs stay as oracle evidence only. `battle/enemy_animations.json` is
  unchanged.

- `Event_RanchOwner`'s alignment walk (`$07259E..$0725CF`,
  [record](../scenes/142_RanchOwner.md#event_ranchowner)). The cartridge loops a frame at a time,
  calling `FieldObj_NPCType7` (`ps4.asm:95230`) and its `loc_49C86` gate (within `$10` of the
  leader's Y, step along X toward him) until the owner's X word equals `Character_1`'s. The port
  runs `MoveActorToActorAxis` on X instead: the scene runner's walk at the party's step pace
  (normally 8 frames a cell), where `NPCType7` steps at `Selector1`'s 16, and without the routine's
  own movement state or its Y gate (the talk range keeps the leader inside it). Both horizontal
  directions take the same path, since the destination is the leader's live X either side. An
  owner already level with the leader spends no frame in either: the cartridge compares the X words
  before its first step, and the port's `BranchIfAligned` skips the walk (a walk to his own cell
  would block the runner for a tick). An owner caught mid-step at the talk starts from the cell he
  was stepping into (the map holds a stepping object at its destination), where the cartridge
  finishes that step inside the loop's `NPCType7` calls. A vertical step leaves his X word alone,
  so the cartridge's compare sees the same column the port does. A horizontal step into the
  leader's column is aligned for the port, which skips the walk, while the cartridge's X word only
  matches once the step completes, so it spends the rest of that step's frames (up to 15 at
  `NPCType7`'s pace) on the loop, each a `VInt_Prepare` that runs `UpdateRNGSeed` and the frame
  counter. Any other horizontal step leaves the port a one-cell walk from his destination, where the
  cartridge also finishes the step first. He ends on the leader's column in every case, the walk is
  at most a cell, and the dialogue that follows is the same; the frames between the press and the
  text, and so the shared RNG stream and palette phase, run up to 8 frames a cell ahead
  of the cartridge, and up to 15 more when the mid-step owner was already heading into the column.
- The dialogue window's lag frames (`DialogueRunner`,
  [record](../scenes/SCENE_DIALOGUE.md#dialogue-timing)). The runner makes lag frames of
  `TextCtrlCode_Portrait`'s decompression only: two per portrait, measured on tape 43. The text
  routines' own work also straddles VInts that find `VInt_Flag` clear: after a new box opens (two
  frames for an `Event_RunDialogue3` box, one for an `Event_RunDialogue5` box, both with a
  portrait) and after a page clears (one). The runner counts those frames as ordinary ones inside
  the typewriter's first three, so `Main_Frame_Count` and the RNG run up to two frames ahead of the
  cartridge per window and one per page. A new `Event_RunDialogue5` window draws its portrait and
  first glyph one frame after the cartridge (tape 43, frame 8623: three lag frames and one, against
  the runner's two and three). A page whose `$F4` replaces a portrait spends its destroy frame on
  the press frame, so the old portrait leaves with the page clear rather than after the clear's lag
  frame (7400 and 7402 on tape 43).
- Panel-load lag outside the isolated `$143`/`$144` measurements on tape 38
  remains unmodelled. The `$F2` handlers' counted VInts are modelled in both
  text loops, including conditional panel-destroy waits
  ([action timing](../scenes/DIALOGUE_ACTIONS.md#retail-timing-and-semantics));
  loads after page clears or window setup combine those routines' lag with
  `Panel_Create`'s decompression, so they do not yet establish a panel-only cost.
- `Event_HuntersGuild`'s teardown (`.terminateguildwindows`, `ps4.asm:151470`,
  [record](../scenes/124_HuntersGuild.md)). The cartridge runs three `Window_Destroy`s, then
  `jmp Map_LoadChunks`; the port takes the windows down on the press and ends the scene on that tick.
  The list window and the text window each close with render bit 1: `loc_68888` restores two columns
  a pass and `bchg #2` runs `DMAPlane_A_VInt` on alternate passes (`loc_688A8`). The portrait window,
  there only if `$FFFFECA4` bit 0 was set, closes with render bit 0: one restore and no VInt. A window
  `W` cells wide (its `WinGroup_Event` width byte plus one) spends `ceil(ceil(W / 2) / 2) + 1` VInts,
  derived from the code and not measured on the oracle. Those frames read no pad and run no
  `RunMapUpdates`, but each VInt also runs `UpdateRNGSeed` and increments `Main_Frame_Count`
  (`ps4.asm:617,623`). So the field gets the pad back that many frames sooner, the windows do not
  animate shut, and the shared RNG stream and absolute palette phase leave the guild that many frames
  behind the cartridge.

- `Event_PickingFifthCharacter` (`$071E66`, `ps4.asm:151681`,
  [record](../scenes/181_PickingFifthCharacter.md#deviations)), four differences:
  - **The routine words.** Each `loc_72182` row's eighth byte and `loc_721AA` build the objects' routine
    words (`$82BC` plus the byte for the friend restored at their stand, `$8000` plus it for the new party
    object). The port draws the restored object from its map record and a party member from its roster id,
    so neither is carried: the pack's table has no art byte. The restored object keeps the party object's
    facing, as the struct copy leaves it.
  - **The two table walks.** Finding no row whose stand is the cell ahead of the leader, the cartridge
    runs on past the table with `d6 = $140` (object `$FFFFC580`, the row after the last). Finding no table
    character in the party (`loc_72156`), it indexes slot 5, past `Current_Party_Slots`. Neither is
    reachable: the friends are static on their stands, and no story state after `Cutscene_Reunion` puts a
    full party together without one of them. The port faults (`SceneFault::NoFifthRow`) in both cases
    instead of inventing a row.
  - **Macro traps.** `Event_RemoveCharFromMacros` (`ps4.asm:133433`) jumps to `ErrorTrap` on a macro in use
    that lacks the leaver, and `Event_AddMacro` (`ps4.asm:133467`) does on one with no free command. The port
    wires every story join/leave through `GameState::add_to_macros` and `remove_from_macros` and leaves a
    missing or already-full macro alone instead of trapping. In an AUTO round, a member a macro has no
    command for takes the plain attack `Event_AddMacro` would have written, aimed by the same largest-deficit scan
    as any macro swing (`ps4.asm:8328-8329`, `macro_exec::resolve_macro_command`).
  - **The trail.** A party object whose destination is more than a step away walks there
    (`FieldObj_GetAutoInput`, `ps4.asm:93232`); the port's trail otherwise snaps a follower that is not
    adjacent. `Party::walk_in` gives that walk to the members the routine seats off the trail, and to those
    behind them, and keeps it across a scene handoff. Other followers keep the snap.
- **The Pengu Feed thief's walk pace (`$96`).** `Event_PenguinFeedStolen`
  (`$0735F6`, `ps4.asm:153259-153328`, [record](../scenes/161_PenguinFeedStolen.md)) writes
  field-object slot 2 (`$FFFFC380`) with routine `$368` (`loc_4B30C`) and art tile `$342`, then
  runs `Field_LoadSprites` and `Field_BuildSprites`. The pack extracts the `($368, $342)` sheet
  from `ZosaItemShop` (`$12A`) and the native renderer draws `ObjectOp::Spawn` actors following the scene cast's
  live pixel position and facing until despawn or map load. The thief's walk speed, eight frames a
  cell, is the cast's step rate and is not measured against `loc_4B30C`.
- `Event_MonsenEarthquake`'s facing frames (`$2C`, `ps4.asm:147499-147814`,
  [record](../scenes/143_MonsenEarthquake.md)). Retail's `Event_UpdateObjFacing`
  (`$05A936`) ends in a `VInt_Prepare` in the US build. Outside Gryz's spin, which keeps it, the
  scene calls it 15 times, 16 with Rune, and twice through `loc_6E670`, which calls it once for each
  party slot that is filled (4, or 5 with Rune). The port's `Face`, `FaceOppositeOf` and `FaceParty`
  take no frame, so the scene is 23 frames shorter without Rune and 26 with him: the informant's two
  turns, the party's four or five, Gryz's two and Chaz's and Rika's after the spin, the second
  villager's own turn, Chaz's four as he looks about, and the two `loc_6E670` passes. Each lost
  frame runs no `Field_UpdateObjects`, no `RunMapUpdates` and reads no pad, so no object moves on it in either build, and every walk and wait lines up with the
  cartridge's. What drifts is the VInt's own work: `UpdateRNGSeed` and `Main_Frame_Count`
  (`ps4.asm:617,623`), so the shared RNG stream and absolute frame phase leave the scene that many
  frames behind the cartridge, and the turns show a frame sooner. The villagers' creation is not a
  deviation: the `dest` Y the scene writes from the X word is overwritten by
  `FieldObj_NPCScriptMove`'s setup before the object's one pass, so nothing moves on that frame.
- **The vehicle refusal opens in the dialogue window.** `Event_GettingOffVehicle`
  (`ps4.asm:145397-145413`) draws `CannotGetOffString` into window 0 with window tiles and holds
  it until `Joypad_Pressed` has a direction, A, B or C. The port opens the same string (from the
  pack) in the dialogue window, closed by the dialogue's own press, and then reloads the chunks as
  the cartridge does. The party, the selector and the music are the cartridge's. Recorded in
  [207](../scenes/207_GettingOffVehicle.md).

- Kadary's `Event_FaintingPriest` (`$24`) and `Event_ZioFanatic` (`$31`)
  (`ps4.asm:147047-147092`, `:148262-148298`, [record](../scenes/164_KadaryPriestAndBeliever.md)):
  - **Facing frames.** Each turns its speaker with one `Event_UpdateObjFacing` (`$05A936`, a
    `VInt_Prepare` at its end in the US build) before its first line. The port's facing ops take
    none ([#164](https://github.com/TusanHomichi/PSIV/issues/164)), so each opens its text one frame
    sooner. Nothing moves on that frame; the RNG seed and `Main_Frame_Count` (`ps4.asm:617,623`) fall
    one frame behind.
  - **The faint animation is not oracle-captured.** `$24` gives the priest routine `$180`
    (`FieldObj_FaintedPriest`) and holds 46 frames for its script. The pack extracts the
    `($180, $3FB)` sheet from `KadaryChurch` (`$069`) and the native renderer swaps the rewritten NPC onto its
    play-once `walk_down` faint animation (holding the final collapsed pose until map reload);
    native vs. oracle capture verification remains unpinned.
  - **The writhing believer takes a cell, not 8-pixel-rounded pixels.** `$31` copies object 4's
    live `$30`/`$34` into object 9 and rounds each down to 8 pixels (`lsr.w #3` / `lsl.w #3`,
    `$06EE5E..$06EE81`). The port's `ObjectOp::SpawnAt` gives object 9 object 4's cell, the one the
    map holds for him, with no sub-cell offset. Standing still, object 4 is on a 16-pixel cell on both
    axes (his record is (`$140`,`$1F0`), and a wander step is one cell), so the rounding changes
    nothing and the two agree exactly. They differ only when he is talked to mid-step, which the
    cartridge allows (`Interaction_ChkObjects` finds a stepping object at its destination; see
    [NPC_WANDER](../field/NPC_WANDER.md#interaction-while-moving)): the port's map has already moved
    him to the destination cell, while on the cartridge his pixel position is short of it on the
    walked axis, and the other axis is a multiple of 16 and unchanged. Rounding down, a believer `k`
    pixels into a step right or down lands on his origin cell (`k` < 8) or the half-cell between
    (`k` ≥ 8), never the destination; one stepping left or up lands on the half-cell (`k` ≤ 8) or the
    destination (`k` ≥ 9). In those cases the cartridge's writhing believer is drawn up to one cell
    back along that axis, and its blocking and talk position (`$31` → `$1F`) follow its pixels there
    until the next map load drops him, where the port draws, blocks and answers from the destination
    cell. The scene's frames, its lines and the flags it writes are the same either way.

- `Event_DyingBoy` (`$86`, `ps4.asm:152726-152855`, [record](../scenes/163_DyingBoy.md)) differs
  from the cartridge two ways, neither of which changes a flag, an item or where anyone stands:
  - **Facing frames.** It calls `Event_UpdateObjFacing` (`$05A936`, a `VInt_Prepare` at its end in
    the US build) once for the boy, once for each filled party slot through `loc_5A97C`, and once
    for Chaz: seven frames with a five-member party. The port's facing ops take none
    ([#164](https://github.com/TusanHomichi/PSIV/issues/164)). Nothing moves on those frames; the
    RNG seed and `Main_Frame_Count` (`ps4.asm:617,623`) fall that many frames behind.
  - **The sword animation is not oracle-captured.** `FieldObj_ChazAlisSword` (`$334`, tile `$43C`)
    is extracted from `CulversHouse` (`$0E7`) and drawn at its literal `($1D0, $1B8)` position as a
    play-once `walk_down` temporary object while Chaz's sprite is hidden for 164 frames; native vs.
    oracle capture verification remains unpinned.

- The facing frame in Torinco's `Event_DyingBoyFather` (`$84`), `Event_FatherAfterBoyRecovery`
  (`$85`) and `Event_MeetingSekreas` (`$87`) (`ps4.asm:152706-152725`, `:152856-152865`,
  [record](../scenes/162_TorincoCulvers.md)). Each turns object 0 with one
  `Event_UpdateObjFacing` (`$05A936`), whose US build ends in a `VInt_Prepare`, before its text.
  The port's `FaceOppositeOf` takes no frame (the engine-wide gap is
  [#164](https://github.com/TusanHomichi/PSIV/issues/164), which also owns charging it), so each
  scene opens its text one frame sooner. That frame runs no `Field_UpdateObjects`, no
  `RunMapUpdates` and reads no pad, so nothing moves on it and the text, the turn and the flag are
  the same. What drifts is the VInt's own work, `UpdateRNGSeed` and `Main_Frame_Count`
  (`ps4.asm:617,623`): the shared RNG stream and absolute frame phase leave each scene one frame
  behind the cartridge. `torinco_scenes.rs` pins the zero-frame turn, so #164's fix fails it and
  retires this entry.

- `Event_WreckageEngine`'s swap and palette (`$29`, `$06DBE8..$06DE7B`, `ps4.asm:147172-147370`,
  [record](../scenes/206_WreckageEngine.md)). Four differences, kept on purpose:
  - **Rika absent, at both branches.** Both `FindCharacterSlot(5)` / `tst.b d1` / `beq` tests
    (to `loc_6DCB2` before the reading, to `loc_6DE58` after it) branch only when Rika leads.
    Without Rika, `d1` is `-1`, so the cartridge takes the swap path at each: the first stores
    `lsl.w #6` of it (`$FFC0`) in `$FFFFECD0`, both walk the object `$40` bytes before
    `Character_1` alongside the leader, the first turns that object up, and the second turns the
    leader up and pans the camera back to him. The port's `WreckageOp::BranchIfLeads` takes
    `if_leads` when Rika is absent, as when she leads: no swap and no `Face` either time, and no
    pan back. Rika is in the party whenever the Wreckage is reachable, so no campaign reaches this.
  - **The swap's pace.** `loc_6DE7C` runs `Field_UpdateObjects` and a `VInt_Prepare` a frame at a
    time, with `Joypad_Held` cleared, until the leader's `$30`/`$34` reach its `$38`/`$3A`. The
    port's `MoveActorOffset` / `MoveActorToActorAxis` legs, each ended by `WaitForActor` on the
    leader, walk at the scene runner's step pace. The leader and Rika end on each other's cells in
    both; how many frames each leg takes was not measured on the cartridge, so the frames from the
    first text to the resumed one, and the RNG and frame phase after them, may differ by up to the
    difference in pace over the three legs, each way.
  - **The facing frames.** `Event_UpdateObjFacing` (`$05A936`) ends in a `VInt_Prepare` in the US
    build; the port's `Face` takes none. The scene turns Rika after the swap and the leader after
    the swap back, so it is two frames shorter (none when Rika leads), with the same drift as
    `Event_MonsenEarthquake`'s above.
  - **The palette words are logged, not drawn.** The cartridge adds `$220` to
    `Palette_Table_Buffer+$1A` four times, eight frames apart (`loc_6DD6C`), and `loc_6DE58` writes
    `$620` and `$2CE` to `Palette_Table_Buffer+$7C`/`+$7E`. The port keeps each as a
    `PresentationOp` (`AddPaletteWord`, `SetPaletteWords`), with every wait between them; the
    runtime's CRAM model applies them, and the map, sprites, panels and dialogue window draw
    from it ([SCENE_PRESENTATION.md](../scenes/SCENE_PRESENTATION.md#drawing-the-cram)). No game
    state reads them.

- **Dezolis dismount frames run no object pass.** The mounted branches of
  `Event_CarnivorousTrees`, `Event_SavingKyra` and `Event_EclipseTorchUsed`
  end their dismount with `jsr Field_UpdateObjects` / `jsr VInt_Prepare`
  (`$07080C`, `$0708EE`, `$070220`): one frame, no `RunMapUpdates`, after the
  party objects are rebuilt on `Character_1`. The port waits that frame as a
  bare `WaitFrames { frames: 1 }`, so the frame count and the missing map
  updates match, but no field object runs on it: native scene frames run no
  field-object tick at all
  ([#470](https://github.com/TusanHomichi/PSIV/issues/470)), and the pass's
  visible work here, the rebuilt party objects' first update, is the
  runtime's dismount (`set_vehicle_index(0)` stands the party on the
  machine, [VEHICLES.md](../field/VEHICLES.md)). The wait census keeps each
  frame as a row with defect #470 (`scenes/wait_census/rows.rs`).

- **Eclipse Torch: what the flashes and creations leave out.**
  `Event_EclipseTorchUsed` (`docs/scenes/56_EclipseTorchUsed.md`) runs both
  white flashes, their two map-update frames (`$070266`, `$0702A8`) and
  their forty `loc_58666` restore frames (`$070270`, `$0702B2`) as the US
  bytes do, through the runtime's CRAM model. Three parts of the object
  sequence differ:
  - The 80 frames of `DoMainUpdatesLoop($4F)` (`$07044C`) are still a `Wait`
    whose map-update frames step the active `$338` Eclipse Torch objects
    (`Runtime::tick_eclipse_torch`), animating all nine flames through mappings
    0/1/2/3 and clearing them on passes 32/48/64 before dialogue `$2A` opens,
    while VInt-only frames (`WaitFrames`) never advance them. Explicit per-wait
    policy (`SceneOp::WaitMainUpdates` / `SceneUpdatePolicy`) now exists
    ([#573](https://github.com/TusanHomichi/PSIV/issues/573)); migrating
    `Event_EclipseTorchUsed` and the remaining scenes belongs to
    [#470](https://github.com/TusanHomichi/PSIV/issues/470)/[#698](https://github.com/TusanHomichi/PSIV/issues/698).
  - The nine `$338` objects (`$0702E4..$07041D`) carry their literal
    positions, `$6` sequences (0/4/8) and initial `$11` delays (7/11/15).
    The core routine follows US `loc_4FAE0` and `FieldObj_Animate2`: mappings
    0/1/2/3 change after 8/12/16 passes per mapping, and the pre-animation
    index-3/duration-0 test clears on pass 32/48/64. Before the first pass
    no sprite has been built. Runtime snapshots supply the renderer's mapping and
    position, without a renderer timer. The pack extracts the `$338`/`$3AF`
    sheet from the US Nemesis upload at `$1D712C` on Dezolis map `$001`:
    mappings `$5132A/$51332/$5133A/$51342`, selected through `$502C2` and
    sequences `$50396/$503A8/$503BA`. Both the isolated object-API suite and
    the live `Event_EclipseTorchUsed` run verify all nine slots, mapping
    transitions, clearing passes, and VInt-only non-advancement; the single
    pre-DMA `Field_UpdateObjects` call at `$070430` remains under
    [#470](https://github.com/TusanHomichi/PSIV/issues/470)/[#698](https://github.com/TusanHomichi/PSIV/issues/698).
    Matching native/retail captures remain
    [#698](https://github.com/TusanHomichi/PSIV/issues/698).
  - `$07041E..$07043B` and `$070466`, the 16-word copy of the chunk definition
    at `$FFFF6100` (`$08`) over `$FFFF6960` (`$4B`, `move.w #$F, d7` / `trap #1`),
    `RefreshPlaneBG` (`$070436`) and `MapDataMan_Dezolis`'s `loc_525AC`
    flagged load (`$0525AC`) now run through one shared chunk-definition copy
    path (`CopyChunkDefinition` + `ReloadMapChunks` / `ChunkDefCopy`,
    [#676](https://github.com/TusanHomichi/PSIV/issues/676)), updating every
    occurrence of chunk `$4B` on Dezolis live before dialogue `$2A` and on
    flagged map loads. `Field_UpdateObjects` at `$070430` remains under
    [#470](https://github.com/TusanHomichi/PSIV/issues/470), and
    `DMAPlane_B_VInt`'s frame (`$07043C`) stays a bare `WaitFrames` under
    [#546](https://github.com/TusanHomichi/PSIV/issues/546).
  - Against tape 46 (`docs/scenes/SCENE_PRESENTATION.md`), two more
    differences, neither this scene's alone: panel `$10D` is not decoded
    ([#413](https://github.com/TusanHomichi/PSIV/issues/413)), so the native
    keeps the field's foreground, the party and palette line 3 where the
    cartridge shows the panel. And the cartridge spends eight lag frames on
    the panel's load and six on the `$1D712C` art's (`$0702DE`), which the
    port does not ([#681](https://github.com/TusanHomichi/PSIV/issues/681)).
    The following `RefreshPlaneBG` (`$070436`, also missing under #674)
    spends two more held frames. The [instruction-boundary measurement](../../oracle/CAPTURE.md#scene-load-measurements)
    separates those from decompression: Nemesis returns during 7444,
    background refresh returns during 7446, and the next counted frame is 7447.

- **Garuberk arrival-door refresh** (`$06F612`, `$06F792`): each existing
  `WaitFrames(1)` spends the explicit `DMAPlanes_VInt` frame after the arrival
  chunk writes, but does not run the preceding retail `RunMapUpdates`.
  The refresh CPU boundary and this update gap belong to
  [#546](https://github.com/TusanHomichi/PSIV/issues/546); the
  [door frame assignments](../scenes/103_GaruberkTowerDoors.md#dma-frame-ownership)
  distinguish it from the opening/closing waits and step-out movement.

- **Layout/animation CPU refresh boundaries and two missing DMA frames.**
  [The seven caller classifications](../scenes/DMA_FRAME_OWNERSHIP.md)
  distinguish existing wait consumers from missing refresh work owned by
  [#546](https://github.com/TusanHomichi/PSIV/issues/546). Le Roof's
  `$070596/$07059C` refreshes and `$0705A2` DMA are one immediate
  `ReloadMapChunks`; Tyler's grave writes at `$06FCF4` and refreshes at
  `$06FCF8` before the unspent `$06FCFE` DMA. Neither native op waits.
  Rune's `$06DBD2`, Machine Center's `$06B5D8`, Eclipse Torch's `$070436`,
  Juza's `$06FBA6` and Wreckage's `$06DD34` CPU refresh boundaries also
  remain #546's; their explicit DMA frames already have named wait consumers.
  Juza now preserves all eight table phases and their 56 explicit DMA frames;
  this does not establish CPU refresh parity or the grave's event-return timing.

- **Sound driver: guarded paths and retained approximations.** `psiv-sound`
  follows the SMPS driver (`reference/ps4disasm/sound/ps4.sound_driver.asm`)
  and the Z80 DAC driver (`ps4.dac_driver.asm`) except where listed below.
  Guarded paths take malformed data where retail misreads it. A soak with a
  counter on each path played every music and effect record for 3,600
  frames, and retail data reached none of them (the paths that stop a track
  are soaked again by `every_retail_sound_runs_a_minute_without_an_error`):
  - `cfE9_SetLFO` (`ps4.sound_driver.asm:1585`) writes `$22` and the
    AMS/FMS bits of `$B4`. For each bit set in its operand's top nibble,
    retail also sets the AM-enable bit of an operator's `$60` register,
    reading those bytes through a pointer it does not set up for this
    (`movea.l $20(a6), a1` / `adda.w #9, a0`); the port writes none.
  - On a PSG track, `E9` writes nothing where retail would send its channel
    byte through `WriteFMMain_Z`. Likewise, `E6` changes the volume without
    `RefreshFMVol`'s FM writes.
  - `cfFE_SpcFM3Mode` (`:1946-1962`) indexes `FM3_FreqVals` (`:1964`) with
    any byte; a selector above 3 reads the code after the table. The port
    stops the track with `SequenceError::InvalidFm3Selector` instead.
  - FM frequencies are written as 14 bits (block and F-number). Retail's
    detune and modulation add (`DoModulationEnv`, `:335`) can carry into
    `$A4` bits 6-7, which the YM2612 ignores.
  - The loader and `SoundSequence::validate` refuse data that retail would
    misread rather than play it:
    - a music FM index past 5 (the second DAC slot `$160(a6)`);
    - an effect channel byte other than `0-2`, `4-6`, `$80`, `$A0`, `$C0`
      or `$E0`;
    - a volume envelope the sequence lacks.
  - A volume-envelope read past the envelope's bytes sends nothing.
  - A DAC pitch past `$9D` reads past `zPitchJumpTbl`; it plays at the
    slowest rate.
  - Modulation stops the track (`SequenceError`) where retail would misread:
    - `F1`/`F4` selecting an envelope `ModEnvPtrs` lacks (retail reads the
      pointers after it);
    - `F1`/`F4` turning the sweep on with no `F0` before it (retail reads
      its operands through a null pointer);
    - an envelope read past its bytes, or one that loops without reaching
      a step (retail hangs).

    The loader refuses a music PSG descriptor's `+4` byte with bit 7 set,
    which would be such a sweep.
  - `cf00_PanAnim` (`:1967`) with type 0 branches into the data at
    `loc_D1534`; the port turns the animation off and reads only that
    byte. A type past 3 jumps past `StartPanAnim`'s table, and a table or
    step past `PanAnimPtrs`' nine bytes reads the code after them; the port
    stops the track. A step past its own table into the next is retail's
    and kept: `$91`, `$92` and `$95` step into table 3's first byte.
  - An effect on FM6 (channel byte 6) holds the music DAC track and mutes
    its sample; retail's `BGMChnPtrs` (`:826`) would mark music PSG1. One on
    FM1 or FM2 holds that music track, where retail indexes before the
    table. Retail effects use FM4, FM5 and `$C0` only.

  These differences are reached in play:
  - `PlayMusic` ends with `addq.w #4, sp` (`:743`), so retail updates no
    track in the frame a song starts and its tracks read their first notes
    a frame later. The port starts them in the request's frame.
  - `StopSFX` (`:910`) hands each FM channel back to its music slot even
    when no song is loaded. Retail then sends a voice read through a null
    pointer to FM1. The port writes nothing.
  - The game's only direct fade write (`loc_75748`, `ps4.asm:154861`) sets
    `$4(a6)` to `$1F` before requesting `$FB`. Retail therefore raises the
    music volume once in that frame, before `FadeOut` resets the count. The
    port has only the `$FB` request, so that fade has one step fewer.
  - `DoFadeIn` (`:1258`) runs only while `$28(a6)` is set, and nothing
    outside it writes `$28(a6)`, so the port has no fade-in.
  - `GetPSGFreq` (`:1346`) reads the 68k code after `PSGFreqs` as periods
    for note indexes past its 70 entries. The port sends period 0 there,
    the value of the table's last entry.
    - This reaches the noise percussion of music `$94` and `$AA`, and a few
      notes of `$83`, `$8C` and `$8F`.
    - The noise tracks sound the same: their `F3 E4` noise rate ignores
      tone 3's period.
    - The few tone notes are inaudible instead of a stray pitch.
  - DAC sample rates come from the Z80 loops' instruction timings:
    - `zDoDACSample` through `zDoSampleDelay` takes 339 T-states plus 4
      for each NOP waited (`ps4.dac_driver.asm:68-300`).
    - `zDAC_VolCtrl` takes 463-469 (`:304-418`).

    Retail reads samples through the 68k bank window, and the bus waits
    that adds are not counted, so the port's rates are slightly high.

- **YM2612: the clean-room `opn2` model (2026-12-11).** `psiv-sound`'s FM
  chip is [`opn2`](https://github.com/TusanHomichi/opn2), the standalone MIT
  model of the discrete YM2612. It replaced Nuked OPN2, the LGPL C core the
  build compiled from the Genesis Plus GX checkout. `opn2` is written from
  public sources only: the YM2608 (OPNA) Application Manual's FM section,
  Nemesis's and Sauraen's YM2612 hardware notes, Mega Drive hardware notes,
  and black-box measurements of the previously shipped Nuked OPN2 core.
  The probes supply register writes and compare output samples. No emulator
  source was consulted. Its crate docs name the source of each table and
  choice, and what it leaves out (the busy flag, writes landing inside a sample, the
  LSI test registers, a console's analog filter).
  - Each register write lands on a native sample boundary, at the
    write's tick. The C bridge clocked its core 2 to 26 internal cycles
    past each write.
  - `FM_GAIN` ([`fm.rs`](../../rust/psiv-sound/src/fm.rs)) scales `opn2`'s
    ±2048 full scale by 33/16, so a channel level `L` sounds as
    `33 × L / 32768`, the previous core's level, clamped to signed 16-bit.
  - A black-box comparison ran both cores over PSIV's music and effects
    before the cutover (the verification lane's reports; not in the
    repository). With every write on a sample boundary for both, 107 of
    120 audible records are bit-exact and none is below 20 dB SNR (lowest
    44.3 dB). On the path PSIV ships, each tick's writes at that tick's
    sample, RMS level differs by +0.01 dB median and −1.20 dB at worst.
    No record panics or clamps. These figures use the ×2.0625 gain, which
    the lane's first report derived: `opn2` alone sits 6.29 dB below the
    previous core.
  - Under its registered criteria the comparison's verdict was "needs
    further tuning". The two misses at cutover involved effect `$CA` on the
    shipped path at the native rate and two effects with writes aligned.
    For `$CA`, spectral correlation fell from 0.741 to 0.705 and STFT error
    rose from 8.00 to 9.98 dB relative to the earlier v5 build. With writes
    aligned to sample boundaries, `$CA` matched exactly. The aligned misses
    on `$98` and `$EB` (88.2 and 67.5 dB) came from one envelope step after
    a channel was keyed off and on again four samples apart, on a slot
    with SL 15 and D2R above 0.
  - In the aligned re-key probe (#894), the last 16 attenuation codes
    reach full silence on the following sample. A key-on on that sample
    can still use the prior level. The
    [envelope timing test](https://github.com/TusanHomichi/opn2/blob/main/tests/envelope_timing.rs)
    compares the new attack with a key-on from rest at the same clock.
    The local black-box comparison now matches 110 of 120 audible records
    in each chip mode, including `$98`, `$9A` and `$EB`. This comparison
    uses sample-aligned writes. The shipped write timing is unchanged.
  - Sweeping a first decay rate write (D1R 28 to 8) over 12 samples
    on each of 24 slots puts its first use one sample after landing
    for slots 14–23 and two samples after landing for slots 0–13.
    The same test checks which adjacent writes change the waveform.
    With this timing, `$C0` also matches sample for sample, bringing the
    aligned count to 111 of 120 audible records in each mode. The AM
    enable bit in the same register keeps its previous timing.
  - [Carrier selection](https://github.com/TusanHomichi/opn2/pull/1)
    uses the algorithm at the channel accumulator, twelve slots after
    the operator starts. When a write switches to or from algorithm 7,
    channels 1 and 2 use the previous carrier bit for operator 1 for
    one more sample. Both chip modes matched all 180 aligned routing
    probes and 14,364 extended cases. The aligned comparison now matches
    112 of 120 audible records in each mode, including `$B1`. The shipped
    timing comparison gave the same results at both sample rates.
  - [Envelope rates](https://github.com/TusanHomichi/opn2/pull/3) apply
    the same delay to key scaling, second decay and release as to attack
    and first decay. A key-on that overtakes an earlier write to `$50`
    carries its attack rate and key scaling. Both chip modes matched
    6,048 aligned synthetic cases apiece. The aligned comparison gained
    `$89`, `$9B` and `$A0`, bringing it to 115 of 120 audible records per
    mode. No previous exact match was lost. The shipped write timing
    differs from the aligned test. At native rate, reported STFT error
    on `$BF` fell by 0.01 dB in discrete mode and 0.02 dB in CMOS mode.
  - [Detune and AM](https://github.com/TusanHomichi/opn2/pull/4) take
    effect at operator slot 14 for detune and AM enable, and slot 8 for
    AM sensitivity. Both chip modes matched all 672 detune and 48 AM
    cases. In each mode 179 more of 3,000 synthetic voice rewrites
    matched exactly, with no losses. The aligned comparison gained
    `$BF` in both modes (116 of 120 audible records). At normal write
    timing, all 122 records kept the same measurements at native rate
    and 44.1 kHz in both modes.
  - [Envelope key code](https://github.com/TusanHomichi/opn2/pull/5)
    follows pitch by one native sample. A key-on that arrives first
    carries the pitch committed at its register write. Both modes matched
    all 1,863 pitch probes and 3,456 rate sweeps. With writes aligned,
    `$AF`, `$B2`, `$E9` and `$EC` now match too. Both stereo channels of
    all 122 records (120 audible) were sample-exact in each mode.
    Compared with the detune and AM revision at the original write
    times, only `$9A` and `$CA` changed in the reported measurements.
    At native rate, STFT error fell by 0.01 dB
    on `$9A` in discrete mode. At 44.1 kHz in both modes, STFT error
    fell by 0.01 dB on `$CA` and spectral correlation fell by 0.0002.
    Synthetic tests still show mismatches on sustain-level changes and
    on 10 of 3,000 complete voice rewrites in discrete mode (9 in CMOS).

- **Crates.io `opn2` `0.2` and `sn76489` `0.2` cutover (2026-12-17).** Both chip
  dependencies in `psiv-sound` use crates.io caret specs (`0.2`) without git
  pins (`rust/deny.toml` and `bevy/deny.toml` retain only `reborn-kit` in
  `allow-git`), and [`psg.rs`](../../rust/psiv-sound/src/psg.rs) moves from the
  prior in-tree 15-bit LFSR point-sampled model onto
  [`sn76489`](https://github.com/TusanHomichi/sn76489) (`ChipVariant::SegaVdp`):
  Mega Drive VDP 16-bit XOR LFSR (`0x0009` taps, `0x8000` seed), hardware
  period-0 constant-high behavior, 16-tap BLEP band-limited resampling, and
  `PSG_GAIN = 4 × 0.18 / π` to preserve the previous FM/PSG loudness balance.

- **Mods on reborn-kit, pack format 5 (2026-12-11, #885).** Mod loading, the
  load order, where saves go and `settings.json` persistence run on
  [reborn-kit](https://github.com/TusanHomichi/reborn-kit)
  ([`mods/`](../../rust/psiv-data/src/mods/)). No cartridge rule changed; these
  are the deliberate changes players and mod authors see
  ([modding guide](../MODDING.md)):
  - Every pack carries a `mod.json`, so the pack format went from 4 to 5. A
    format-4 pack is refused at startup and the setup screen rebuilds it.
    A missing or invalid root descriptor also returns to setup. The game
    reserves both root IDs, `psiv` and `sandbox`, to avoid save collisions.
  - `mod.json` is the kit's descriptor (`schema_version`, `kind`, `requires`,
    `load_after`, `load_before`, `conflicts`, `game.psiv`). The old
    `format_version`, `pack_format_version`, `order`, `enabled`,
    `dependencies`, `replaces_base` and `author` are refused with the change
    each needs, and `psiv-pack mod init` takes `--requires` and `--load-after`
    where it took `--dependency` and `--order`.
  - The load order and which mods are on live only in `settings.json`. An
    order that breaks a mod's rules starts no mods and offers the kit's
    suggested order. **Disable & Retry** writes `settings.json`, never the
    mod's `mod.json`.
  - Keyed tables take only the keyed-object form (`{"10": {...}}`), `$add` is
    an object keyed by the new key where it was a list, and grid cells are
    `[row, col, value]` triples only.
  - Two overlays that write the same field or asset with no `requires`,
    `load_after` or `load_before` between them are refused. Before, the later
    one won and `psiv-pack mod check` printed an overwrite advisory.
  - A reference left dangling by a deleted record names the mod that deleted
    it, found before the composed pack loads.
  - `psiv-pack mod diff` exports an added dialogue entry whole under `$add`,
    where it wrote the `lines` shorthand.
  - Overlays that only replace art or audio share the vanilla `saves/`. The
    sandbox root saves in `saves/mods/sandbox/`, where it used `saves/`; its
    old files are not moved. Skipping mods keeps the root's save folder.
    A folder an older release used for the same
    mods is reported once and gets a `SAVES_MOVED.txt` note naming the new one.
  - A `settings.json` older than the oldest migration is opened read-only
    with defaults and left as it is, where it was moved aside as damaged.
    An older file that would migrate while a pack or the mods folder cannot
    be read is kept as it is and saving is locked for that session, so a
    pack the scan missed never loses its place or switch. The Mods screen
    disables edits while settings are locked. Migration skips legacy mod IDs the
    kit cannot load, including those starting with `-` or `_`. The log
    names each skipped entry's location. The settings backup keeps the IDs.

## Public reverse-engineering references used

- `squidfeatures/ps4disasm` (`ps4.asm`, `ps4.constants.asm`), including the documented record layouts and stable symbolic IDs.
- `alechenninger/ps4disasm`, a later fork used as an additional orientation/reference source.

The public disassembly documents, among other things:

- initial character records as 66-byte entries
- inventory records as 22-byte entries
- enemy records as 48-byte entries
- enemy-skill records as 8-byte entries
- techniques, skills, and combo records as 8-byte entries
- vehicle records as 26-byte entries
- character level records as 22-byte entries, addressed through a per-character pointer table
- battle formations as variable-length `$FF`-terminated records inside Kosinski-compressed blobs

## Retail US offsets proven against this ROM

- Enemy data: `0x2816BC`
- Enemy skills: `0x28336C`
- Combo data: `0x285424`
- Vehicle data: `0x2855E2`
- Level pointer table: `0x004074`
- Primary Chaz level table / start of primary progression block: `0x2856B0`
- Mirrored progression block: `0x2A3A42`
- Initial character stats: `0x2A8ACA`
- Inventory data: `0x2A8E28`
- Technique data: `0x2A9BE8`
- Skill data: `0x2A9D28`

Kosinski-compressed blobs (end-exclusive):

- Battle formation indexes: `0x2836EC..0x283E67`
- Battle formation data 1: `0x283E6C..0x2842AE`
- Battle formation data 2: `0x2842BC..0x284713`
- Battle formation data 3: `0x28471C..0x284B7E`
- Battle formation data 4: `0x284B8C..0x284F7C`
- Boss formation data: `0x284F7C..0x285012`

- Shop inventories (`ShopInventories`): `0x0681A4..0x0682A3`, 49 `$FF`-terminated lists indexed by `GetOffsetByID_FF_Delim` (terminator counting, no pointer table, no bounds check — the bound lives in the data, corroborated by the 49-entry shopkeeper-portrait and greeting tables)
- Shop locations (`loc_68394`): `0x068394`, `$FFFF`-terminated 8-byte entries `(map id, x, y, group<<8|index)`; group 0 is the inn system with its own index space, groups 1–2 read `ShopInventories`

The offsets are accepted only after the full ROM SHA-256 matches the supported retail build, then short known signatures are checked again at those offsets before extraction.

## Important boundary

`ITEM_SYMBOLS` and `ENEMY_SYMBOLS` are disassembly identifiers, not decoded cartridge text. Records now also carry `display_name`, decoded from the cartridge's own name tables; the symbols stay because they disambiguate duplicates the ROM's display text does not (two skills both display as `FLAELI`; the ROM's `SHOOTINSTR` is the symbols' `Shootnstar`).
