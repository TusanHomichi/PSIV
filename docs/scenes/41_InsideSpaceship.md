# `Cutscene_InsideSpaceship`

- **Retail bytes:** `$07606C..$07607D` inclusive, 18 bytes, then the shared helper
  `loc_63BC4` through `loc_64C1E`'s closing `jmp` (`ps4.asm:133499-134714`,
  ROM `$063BC4` to `$064CFF`), the menu and the flight routines it calls. The
  censuses read that span as this scene's shared code, never as a caller's
  (`wait_census::shared_code::SHARED_CODE`).
- **Pointer:** `CutscenePtrs[$0D]` at `$05A580`; scene event `$800D`.
- **Dispatch:** `RunEventsJmpTbl[$21/$23/$24/$25]`, see [Callers](#callers).
- **Data:** `rust/psiv-core/src/scenes/flight.rs`, `INSIDE_SPACESHIP_ROUTE` (54 ops,
  `INSIDE_SPACESHIP` in `post_zio_cutscenes.rs` is those ops). The menu window is
  the session's destination mode, `rust/psiv-runtime/src/session/destination.rs`.
- **Pack:** `ship_menu/` (`rust/psiv-pack/src/ship_menu.rs`): the strings, the
  `WinGroup_Event` records, the palette and eight backgrounds.
- **Evidence:** oracle tape `oracle/tapes/35_ship_destination_menu.tape` and the
  certified pair `ship-menu` (`psiv-native-verify certify`): native tick 101 against
  oracle frame 7293, with state and image checks reported separately.

## Clone audit

The retail `else` pointer at `ps4.asm:120777` selects the body at `ps4.asm:155427`:
`InitVRAMAndCRAM`, `Pal_FadeIn`, `jmp loc_63BC4`. The Grand Cross clone's hack-only
menu bodies are not treated as retail scene records. The text below is the
`revision>0` (English) branch: the strings are `loc_2AAA46`, `loc_2AAA60` and
`loc_2AAA7A` (`ps4.asm:341253-341267`), and Speak, not Start, cuts a flight short
(`:134265-134272`, `:134349-134357`; Start interrupts the pan at `:121572-121573`).

## The menu, `loc_63BC4`

| Step | Source | What it does |
|---|---|---|
| list | `:133499-133535` | `$FFFFED42` takes the mask of the first set flag of `loc_63EF2` (`:133728-133735`), else `loc_63EFE`'s `$88`; each set bit from 7 to 2 names a world 0 to 5 unless it is `World_Index`; the rows go to `$FFFFED43`, the count to `$FFFFED40` |
| screen | `loc_63F00`, `loc_63F2C` (`:133745-133911`) | two Nemesis blobs to tiles `$100` and `$1EB`, two Enigma pictures (Plane A and B), the 32-word palette `loc_1DE158`, and a cover over every marker the mask hides |
| windows | `:133537-133602` | radar SFX (`SpcSFXID_SpaceshipRadar`), `Window_Create(5)` with "Where do you want to go?", `Window_Create(rows + 5)` with a `WinTiles_CursorBox` per row and the names three cells in |
| loop | `:133604-133615`, `loc_64144` | until Cancel, Speak or Camp: `Win_UpdateCursorUpDown` (`:141702`), the palette re-upload with the cursor row's marker lit on frames where `Main_Frame_Count` bit 3 is set, `DMAPlane_A_VInt` |
| Cancel | `loc_63E5E` (`:133692-133726`) | windows destroyed, fade out, `Map_LoadChunks`, `Field_Map_Index_2 = $FFFF`, the map reloaded at `loc_64B5A`'s row for the current map, `Window_Option_Index` cleared, `moveq #0, d0 / rts` |
| Speak, Camp | `:133616-133690` | `SFXID_Selection`, the prompt window cleared and typed over with "NAME will be" and "the destination." (three frames a character, one while a button is held), `Sound_StopSpcSFX`, a 60-frame wait, the windows destroyed, a fade out, **`World_Index` written from the row (`:133677`)**, then the takeoff: `loc_64568` when the map is the Mota or Dezo Spaceport (`:133669-133674`), else `loc_6488A` |

The cursor is `FieldObj_RedCursor` (`:91856`), spawned by
`InitWindowCursor` (`:141641`): visible 16 frames, then hidden 26 (`timer` `$19`
at start and after every move, reloaded `$F` in `RedCursor_Main` (`:91868`), plus `$A` when it goes
hidden). Speak or Camp stamps `$C6E8` over the row's box (`loc_69A32`,
`:141805`), which is the pattern the visible cursor draws too.

The geometry is `WinGroup_Event` (`:141150`, ROM `$0693A0`): window 5 is
`(7,21)` 26 by 5 cells, window `rows + 5` is `(26,9)` 11 cells wide and `2 * rows + 1`
high; the prompt sits one cell inside window 5, the boxes one cell inside the list
and the names at its x + 3. The pack's `ship_menu.json` carries the records.

## Flights

Three tables, each six rows (`ps4.asm:134540-134610`, `scenes/flight.rs`):

| Table | Keyed by | Row |
|---|---|---|
| `loc_64B02` | the map the party is on | the takeoff map (Motavia, Dezolis, Rykros, Zelan Space, Kuran Space, Air Castle Space) and its start |
| `loc_64B34` | the chosen world | the map the ship crosses and its start |
| `loc_64B5A` | the chosen world, or the current map for Cancel | the landing: Mota Spaceport, Dezo Spaceport, Le Roof Room, Zelan, Kuran, Air Castle |

### Frame clock and return boundary (#77)

All durations below include the initiating frame and exclude the next step's
first frame. The reference is **US retail**, ROM SHA-256
`511f35cc11f88316f8b8940e28ab298bd75a4da193672a80172884d6eb913b6a`.
`oracle/ship_flight.py` runs tape 35 through `tools/oracle_host.py`'s `psiv-oracle` host,
with frame-end CPU registers/return stacks (`--cpu-trace`) and RAM. For the
return leg it changes only the origin map/world of the frame-7000 fixture;
the tape's Speak remains frame **7401**. Source line citations here refer to
`reference/ps4disasm/ps4.asm`; retail bytes, not fork build-address comments,
resolve the caption pointer and mode.

| Ordered step | Source | Mota→Zelan frames | Zelan→Mota frames |
|---|---|---:|---:|
| confirm message, tail wait, window teardown/fade/map setup | `loc_63D46`, `:133616-133690`, `:133778-133833`; default `Message_Speed=2`, `:88668` | 173 (87 glyph waits + 60 tail + 26 entry/close) | 179 (93 + 60 + 26) |
| takeoff `RefreshMap` | `:134183-134191` / `:134392-134400`; body `:121767-121909` | 42 | 18 |
| ship art / sprite DMA | `loc_641A2`, `loc_64230`, `:134192-134194` / `:134401-134403` | 2 + 1 | 2 + 1 |
| takeoff `Pal_FadeIn` | `:134195` / `:134404`; body `:85897-85950` | 16 | 16 |
| takeoff map-update loop | `loc_645E6`, `:134199-134273` / `loc_64908`, `:134408-134453` | 419 | 228 |
| tone increase | `loc_646DA`, `:134274-134292` | 60 | 0 |
| fade out, build sprites/VInt, map-update wait | `loc_6472C`, `:134293-134302` / `:134454-134463` | 14 + 1 + 60 | 14 + 1 + 60 |
| `InitVRAMAndCRAM` | `:134303` / `:134464`; body `:120854-120877` | 15 | 13 |
| planet background | `loc_643B8`, `:134059-134117`, called `:134654` | 18 | 18 |
| planet sprite/setup | `loc_644AE`, `:134118-134166`, called `:134655` | 2 | 4 |
| complete planet caption / text DMA setup | `loc_64C4A`, `:134661-134678`; `RunText2`, `:143694-143734` | 3 CPU frames, **0 per-character waits** | 2 CPU frames, **0 per-character waits** |
| planet fade in | `:134678`; `Pal_FadeIn`, `:85897-85950` | 16 | 16 |
| planet hold | `:134679-134711`, counter `$12B` | 300 | 300 |
| planet fade out / map-update wait | `:134713-134714`, `:134305-134306` / `:134466-134467` | 14 + 60 | 14 + 60 |
| transit `RefreshMap` | `:134307-134320` / `:134468-134481`; body `:121767-121909` | 17 | 41 |
| ship art / sprite DMA | `loc_641A2`, `loc_64332`, `:134321-134322` / `:134482-134483` | 2 + 1 | 2 + 1 |
| transit fade in | `:134323` / `:134484`; `Pal_FadeIn`, `:85897-85950` | 16 | 16 |
| Y camera pan | `loc_5ABDC`, `:121550-121600`, called `:134324-134332` / `:134485-134493` | 128 | 128 |
| sprite placement/VInt | `:134333-134337` / `:134494-134498` | 1 | 1 |
| descent map-update loop, terminal pass included | `loc_64800`, `:134338-134358` / `:134499-134519` | 257 | 257 |
| fade out | `loc_6483A`, `:134359-134360` / `:134520-134521` | 14 | 14 |
| landing `RefreshMap` | `:134361-134375` / `:134522-134536`; body `:121767-121909` | 33 | 24 |
| cutscene return VInt + normal field-reload preparation | `FieldRoutine_Cutscene`, `:120738-120764`; `GameMode_LoadFieldMap`, `:107505-107635` | 1 + 35 | 1 + 25 |
| ordinary field fade in | `GameMode_LoadFieldMap`, `Pal_FadeIn` | 16 | 16 |
| place-name window to field control | `FieldRoutine_PlaceName`, `:136552-136646`, timer `$78` plus draw/teardown DMA | 124 | 124 |
| **confirm to field control** | first `Game_Mode=$0C`, `Game_Mode_Routine=0` after landing | **1,861** | **1,596** |

The menu's fixed fade-outs run at their execution boundaries: `$063E0C`
starts 155 frames after the Mota confirm, 161 after the Zelan confirm; `$063E8A`
starts 12 frames after Cancel. Both run 14 frames. `Panel_DestroyAll` and
`Map_LoadChunks` follow at offsets 169/175 (confirm) or 26 (Cancel), with four
CPU frames of chunk setup. Confirm then writes `World_Index` and takes off at
173/179. Cancel enters `RefreshMap` at 30 and completes its handoff at 55,
including 25 refresh frames. The session retains the background, removes both
windows before the fade, and lends its last marker palette to the existing CRAM
fade. These frames replace parts of the measured 25/55-frame close budgets;
they are not added to them. The confirm text/tail model already accounts for
five of the twelve retail window-destruction frames, leaving seven before the
scene's fade; Cancel leaves all twelve there.

The last three rows (return VInt and reload preparation, fade-in, place-name
window) are not flight-specific: they are `FieldRoutine_Cutscene`'s zero return
through `GameMode_LoadFieldMap` and `FieldRoutine_PlaceName`, which every
cutscene takes. The port runs them as that general reload, with the `$18D` and
`$BF` counts above as two rows of the per-map table
([`FIELD_RELOAD.md`](FIELD_RELOAD.md)): 35 + 16 and 25 + 16 frames from the
return's VInt, and the 124-frame window because the travel table names both
landings. The scene ends at the landing's `LoadFlightMap` and `Return { value: 0 }`.

`RefreshMap`, VRAM initialization and caption generation are CPU/decompression/
DMA work; the disassembly does not give them a constant VInt count. The table's
map-specific spans are measured from the fresh trace's PC/return stack, not
inferred from glyph count. Only these two legs' setup spans are measured.
Other destinations, other message speeds, interrupted flights and the Rykros
branch are not frame-exact claims.

**Fade correction:** all five unique flight `Pal_FadeIn` sites use the same
fixed CRAM model as the entry: `$0645D6` / `$0648F8` (takeoff), `$064C8E`
(shared planet screen, counted once), `$0647B8` / `$064A2E` (transit).
Each spends 16 frames, including display enable and the terminal palette pass. Fade-out spends 14. The old claim that all fades
spend 14 was wrong (`Pal_FadeIn`/`VDP_EnableDisplay`, `:85897-85950`). Since
#637 the route's `FadeOut`s and `InitVramAndCram` spend their own frames on the
CRAM model, as many as the palette's largest nibble needs (14 from white; the
`InitVRAMAndCRAM` row's 15/13 is its fade and `DMAPlanes_VInt`), so the route
holds no `WaitFrames` for them, and `FlightPlanet` spends the planet screen's
setup alone (23/24).

`loc_641A2` copies sixteen ship palette words to line 3 from `$1DE0F8`,
or `$1DE0D8` with `EventFlag_Snowstorm`, after each flight map refresh.
The planet helper copies `$1DE138` to line 4 and `$1DE118` to line 2;
`loc_64550` selects line 1 by world through six longword pointers decoded
into the private pack, together with their target palettes. Line 3 retains `Pal_Init`, with caption
word 47 cleared before the fade. These raw words are pack data, applied by
CRAM's one writer. `Pal_FadeIn` copies the target, clears the live buffer,
waits a dark frame, enables the display, steps every nibble one per frame,
and waits one unchanged terminal pass. It is not a screen-cover timer.

`heavy -- python3 -m oracle.ship_flight --fades --out build/ship-fades` measures the
five sites' six executions on tape 35's two fixtures. It checks call/return
instruction boundaries, every live palette word against its saved target,
and the display bit on every fade frame. Python owns capture orchestration and
CSV-to-JSON adaptation; the `flight-fades` binary in `psiv-compare` owns analysis
and Rust negative controls for wrong words, timing, display and omitted or
duplicated calls (`cargo test --manifest-path rust/Cargo.toml -p psiv-compare`).
The session-pad regression checks those same boundaries at Speak offsets
218/826/1236 (Mota→Zelan) and 200/556/990 (Zelan→Mota), with the existing
map/control, caption and propulsion timeline unchanged. These are state and
timing checks, separate from image certification.

**Propulsion SFX (#629):** the spaceports' loop writes `SFXID_SpaceshipPropelled`
(`$E3`) to `Sound_Index` at the start of each pass whose counter is `$E1`, `$E2`
or `$E3` (`loc_6462A`, `:134220-134221`): passes 226 to 228 of the 419, tape 35
frames 7860 to 7862 (Speak + 459 to 461). The VInt that ends each pass services
it, and `PlaySFX` (`ps4.sound_driver.asm:757-850`) clears the SFX channel and
starts over on every request, at the same priority (`$7F`) as the one
playing. Tape 35 shows the channel at `$FF5280` holding its first note's timer at 9
on frames 7861 to 7863, then counting down from 7864. The route requests it
on the same three ticks, and the native driver restarts an SFX the same way
(`start_sfx`, `rust/psiv-sound/src/driver.rs`). The other maps' takeoff
(`loc_64908`) requests no SFX.

**Pan:** `loc_5ABDC` subtracts home offsets `$98/$58`, masks to twelve bits and
uses the shortest wrapped route. This call selects only Y, speed 2, with the
subject at `start_y*8+$100`; from RefreshMap's initial camera that is 256 pixels,
or 128 frames (`:121550-121600`, `:134324-134332`). Runtime camera glide owns the
state and clock; the Bevy host reads that camera.

**Caption:** US ROM `$064C62` (pointer operand `$064C64`) reads `SpaceTravel_PlaceNamePtrs` at `$2AAADE`;
`$064C78` is `moveq #1,d4`. `RunText2`'s `tst.w d4 / bne loc_6A9CE`
(`:143728-143733`) bypasses the per-glyph DMA/wait path. The final `$FF` queues
DMA (`loc_6AA10` → `loc_6AC98`); it does not create a glyph wait. The pack carries
the six complete, space-preserving dialogue-font lines, not menu-name
substitutes. The palette entry stays zero until counter `$6D`, after 191 of
300 planet frames, then becomes `$EEE` (`:134700-134711`).

**Control:** landing-map write is not control. `FieldRoutine_Cutscene` returns
through `GameMode_LoadFieldMap` (`$08`), the field fade and routine `$1C`'s
place-name window; control begins in field mode `$0C`, routine zero. The
measurement rejects a tape ending at the map write/reload/window. This accounts
for the extra 209/190 frames beyond the old landing-write boundary. The VInt
advances field RNG on the frame clock (`:617`); presentation/setup waits spend
that same runtime clock, not a host timer.

### Opening window and ignored input (#78)

`Window_Draw` (`:139748-139836`, `loc_68690`) grows two columns per pass;
`Window_Render_Mode` bit 1 skips alternate DMA uploads. Tape 35's prompt/list
opening is frames **7246..7257**, with the first pad-reading loop at **7258**
(`loc_63D20`, `:133604-133615`). Its 12 no-input frames are:

| Frames | Visible uploaded columns / work |
|---|---|
| 7246..7252 | prompt 2, 6, 10, 14, 18, 22, 26 columns (7 uploads) |
| 7253 | prompt text DMA (1) |
| 7254..7256 | list 2, 6, 10 columns (3 uploads) |
| 7257 | final odd list column (11 total), text/cursor DMA (1) |

Session exposes `Opening`, uploaded column counts and prompt readiness for
the Bevy host. It consumes pad edges throughout all 12 frames, including the last;
a held Speak is not queued for Choosing. Cursor updates start only afterward.
Close timing remains the measured 55-frame Cancel or 25-frame confirm teardown;
the close window shape animation is still not modelled.

The first `moveq #2,d0` pass uploads; the next bit-2 toggle skips its DMA.
The trace's `cpu_d0` at `DMAPlane_A_VInt` confirms the widths above. On the odd
11-column list, the last Window_Draw pass skips DMA, so the text upload carries
that final column. The regression uses this measured width sequence, not the
implementation's growth formula.

## Callers

Every caller reaches the same menu and leaves the same way: `Event_Index = $800D`
starts the cutscene, and every exit is `d0 = 0`, which reloads the field.

| Caller | Source | Where | Menu |
|---|---|---|---|
| `RunEvent_EnterSpaceship` (`$21`) | `:115743` | Mota Spaceport `$0BF`, Dezo Spaceport `$0D4`: leader X `$1E0..$1F0`, Y `$120` | the flag table; long takeoff |
| `RunEvent_KuranEnterSpaceship` (`$23`) | `:115787` | Zelan `$18D` and Kuran `$190`: Y `$2F0` (row 48) | the flag table; short takeoff |
| `RunEvent_AirCstlEnterSpaceship` (`$24`) | `:115795` | Air Castle `$171`: Y `$370` | the flag table |
| `RunEvent_SilenceTmEnterSpaceship` (`$25`) | `:115802` | Le Roof Room `$0F0`: Y `$120` | the flag table |
| `Cutscene_LeRoofAgain`, `Cutscene_FindingAirCastle` | `:155427` inlined (`jmp`) | end of their own bodies | the flag table; the route is inlined, relative skips |
| `Cutscene_SpaceshipSabotage` | `:155431-155560` | Zelan, after the Canceller | its own copy, mask `$08` (Kuran alone); Cancel (`:155546`) lands on Zelan's `loc_64B5A` row |

Stories that fly without the menu write `World_Index` and run `loc_64C1E`:
`Cutscene_DarkForce1Defeated` (`:156396`, 3), `Cutscene_LashiecDefeated` (`:156940`, 1),
`Cutscene_GumbiousBishop` (`:157065`, 0), `Cutscene_Reunion` (`:157791`, 0) and
`Cutscene_CrashLanding` (`:155847`, 1). The first four carry `SetWorldIndex` now; the
crash landing's write is [43](43_CrashLanding.md)'s.
The Landale writes none.

## Port

- Mask and rows: `destination_mask_byte`, `destination_worlds` (`flight.rs`).
- The menu: `SceneOp::DestinationMenu` blocks the scene; the runtime hands it to
  the session as a `ScenePresentation` event, which opens the destination mode.
  The answer reaches the scene through `Runtime::answer_destination`, which retains
  the chosen world. `CommitDestination` writes `World_Index` after the fixed fade
  and chunk teardown (`travel.rs`). A Cancel skips `cancel_skip` ops, so
  an inlined copy needs no absolute index.
- The legs: `SceneOp::LoadFlightMap { leg }`; `scene_runtime.rs` resolves the table
  by the current map and `World_Index`. A key a table has no row for is a scene
  fault (`SceneFault::NoFlightTarget`), not a no-op.
- `World_Index` is the high byte of the saved word; `Runtime::town_destinations`
  reads it for RYUKA and TELEPIPE (`travel.rs`, `ps4.asm:128945-128975`).
- The cartridge's other `World_Index` readers: `Interaction_DisplayDialogue` picks the
  dialogue tree by it (`ps4.asm:118304-118315`, `WorldDialogueTreePtrs`), the
  RYUKA/TELEPIPE builder picks the town table and, on a confirm, the overworld map
  (`:128954-128970`, `:129410-129418`), and a field save copies it (`:124184`). The
  port reads it for the town lists only; its dialogue trees come from each map's own
  binding.
- Sound: radar on entry, `SFXID_MovingCursor` on a move, `SFXID_Selection` on a
  confirm, `Sound_StopSpcSFX` when the message ends.

## Oracle timeline and port parity

Offsets are from tape 35's Speak at frame 7401. Both legs use ordinary
`Session::frame` pads after a saved-state origin fixture; no test calls a
runtime mutator to advance the flight. The return oracle leg changes the
fixture origin only. These isolated fixtures prove the interaction/timing
path, not a connected campaign route or full-scene visual parity.

| Boundary | Oracle offset | Port offset |
|---|---:|---:|
| Cancel return (existing test) | 55 | 55 |
| Mota→Zelan takeoff map | 173 | 173 |
| Mota→Zelan transit map | 1,216 | 1,216 |
| Mota→Zelan landing map | 1,652 | 1,652 |
| Mota→Zelan field control | **1,861** (frame 9262) | **1,861** |
| Zelan→Mota takeoff map | 179 | 179 |
| Zelan→Mota transit map | 946 | 946 |
| Zelan→Mota landing map | 1,406 | 1,406 |
| Zelan→Mota field control | **1,596** (frame 8997) | **1,596** |

The old port's landing offsets were 1,415 and 1,168 (237/238 short). Those are
retained as historical measurements only. Current tests assert all map edges,
actual control return, the full flight's clock cost, packed caption delivery and
post-control overlay removal. The correction-ladder rung is **compile-time full-route concatenation**
for inlined callers, plus regression tests through the owning runtime, with a repository-owned oracle probe; no shell
sleep or timing workaround.

`ship-menu` is clone tick **101**, oracle frame **7293** and SHA-256
`af4aaf169ea283c1784dad98822f02adcaa64684ccd3a5d037596df58f3300b8`: tick 70
before the scene's `InitVRAMAndCRAM` and `Pal_FadeIn` spent their 15 and 16
frames ([#637](https://github.com/TusanHomichi/PSIV/issues/637)).
The runtime's tick-30 event fixture verifies at tick 101: Choosing, both windows
fully uploaded, cursor hidden and marker blink off.
`cargo run --locked --manifest-path rust/Cargo.toml -p psiv-native-verify -- certify --only ship-menu`
is the image comparison; a state-pin pass is not an
image-parity pass.

## Not modelled

- The windows' close shape animation; Closing still spends its measured interval.
- Speak cutting a flight short (`:134265-134272`, `:134349-134357`; Start interrupts the pan at `:121572-121573`).
- `loc_64C1E`'s branch to `Cutscene_Rykros` (World 2, Rykros flag clear, Dark Force 3
  defeated, `:134644-134655`).
- The planet screen's own drawing during the flight: the pack carries the menu's
  picture only.
- `Message_Speed` options other than the default 2 (`:88668`).
