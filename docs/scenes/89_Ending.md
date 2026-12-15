# `Cutscene_Ending`

- **Retail bytes:** `$078F3E..$07A811` inclusive, 6,356 bytes of executable
  routine, helpers and inline credits data.
- **Padding:** `$07A812..$07AFFF`; the next aligned panel record is at
  `$07B000`.
- **Pointer:** `CutscenePtrs[$21]` at `$05A580`; scene event `$8021`.
- **Dispatch:** `RunEventsJmpTbl[$54]` (`RunEvent_Ending`), after event flag
  `$E8` is set by the Profound Darkness battle handoff.
- **Data:** `ending.rs`, `ENDING` (408 typed ops).

All ranges in this record are inclusive. The cartridge is the USA revision
(`revision=1`) and the disassembly's retail branch is `grand_cross=0`. The ROM
used here is `Phantasy Star IV (USA).md`, SHA-256
`511f35cc11f88316f8b8940e28ab298bd75a4da193672a80172884d6eb913b6a`.

## Entry branch and normal post-battle path

The ending is not the `$8020` battle request with a longer return value. It is
a separate presentation routine. The first bytes make that boundary explicit:

| ROM offset | Retail operation | Typed record |
|---|---|---|
| `$078F3E` | `DialogueTreesToRAM(#$1FC920)`; load dialogue tree 42 | `SetDialogueTree(0x001F_C920)` |
| `$078F4A..$078F50` | On USA/EU, test held Menu (`ButtonCamp`); branch to `$079D0C` when held | documented shortcut; not taken by the normal scene runner |
| `$078F54` | play `Music_Explosion` (`$AD`) | `PlaySound($AD)` |
| `$078F5C` | `InitVRAMAndCRAM` | `InitVramAndCram` |
| `$078F62` | `Pal_FadeIn` | `FadeIn` |
| `$078F68..$078F90` | fetch dialogue entry `$09`, create the window, run `RunText3` | `RunDialogue(9, EndingIntro)` |
| `$078F96` | `DMAPlane_A_VInt` | `DmaPlanes` |
| `$078F9C..$078FAD` | `Pal_IncreaseTone` / VInt loop, raw `#$3B` | `PaletteIncreaseTone(60)`, then `WaitFrames(60)` |
| `$078FAE..$078FCC` | clear panel counter; destroy the optional portrait window and the text window | `WindowDestroy` |
| `$078FD6` | `Map_LoadChunks` from the current map chunk pointer | `ReloadMapChunks` |
| `$078FDC..$078FE2` | raw `#$77` `VInt_PrepareLoop` | `WaitFrames(120)` |
| `$078FE6..$078FF4` | initialise VRAM/CRAM, play `Music_ThePromisingFuture1` (`$AF`), fade | init/music/fade |

Entry `$09` and every `Event_GetAndRunDialogue4`/`Event_RunDialogue4` window
run `RunText3`: no pad, no arrow, a glyph a frame, and each page turns `9n + 1`
frames after its last glyph's (`DialogueWindow::runs_text3`;
[SCENE_DIALOGUE.md](SCENE_DIALOGUE.md#runtext3-the-endings-windows-page-on-their-own)).
Its windows take no input; only the final Start gate does.

The first loop is certified against tape 38 at frames 9893, 9910 and 9950
(`ending-tone-loop-*`,
[SCENE_PRESENTATION.md](SCENE_PRESENTATION.md#certified-pairs)).
`RunText3` returns with the text window and Chaz's portrait up, and the loop
tones them with the panels until `$078FAE` destroys them. The runtime keeps
the window's last page drawn from the text's end to `WindowDestroy`
(`DialogueRunner::hold_page_at_end`,
[#636](https://github.com/TusanHomichi/PSIV/issues/636)). The later texts'
`Event_RunDialogue4` destroys its own window.

The Menu shortcut is real retail behaviour. It skips the normal panel/dialogue
sequence and enters the credits renderer at `$079D0C`. The typed normal path
does not pretend that a held-menu sample exists: the current runtime exposes
the final Start gate, but not a separate “held Menu at scene entry” input. The
shortcut and its exact target remain recorded here rather than silently
claiming parity.

## Fixed fade call census

The US image has exactly these nine direct fixed-fade calls in the documented
range, in normal-path execution order:

| Calls | Offsets |
|---|---|
| Init, In | `$078F5C`, `$078F62` |
| Init, In | `$078FE6`, `$078FF4` |
| Init, In | `$07908A`, `$0790AE` |
| Init | `$079874` |
| Init, In | `$079D0C`, `$079E70` |

None is an explicit `PalFadeOut_ClrSpriteTbl` call: each Init owns its internal
fade-out. The inline credits data at `$07A26C..$07A2B3` (font command and ramp
palettes), `$07A522..$07A55D` (credit commands) and `$07A6DE..$07A72D`
(colour table) contain no such calls; executable helpers sit between them.
The Menu branch at `$078F4A..$078F53` joins the last Init at `$079D0C` and
skips the preceding seven calls; it does not add a second credits sequence.
The native normal path retains the entry limitation above. Boundary tests
also require the last Init after the staff restore and the last fade-in
after credits assets but before stage 1. Credits upload/DMA accounting and
rendering remain the separate gaps below. All five certified Ending frames
precede the repaired credits boundary; their tick pins are unaffected.

## Panel stream: one retail create op per record

The source addresses below are the literal `move.w #panel_id,d0` that feeds
`Panel_Create`; the call itself is four bytes later. Every create is followed by
the recorded `DMAPlanes_VInt` unless the next row says otherwise. The panel
pack grew from 178 to 228 records in this wave: these are the 50 ending-only
IDs, including the easy-to-miss `$17E` final story panel.

| Order | Literal-load offset | Panel ID |
|---:|---|---:|
| 1 | `$078FFA` | `$147` |
| 2 | `$079010` | `$148` |
| 3 | `$07902A` | `$149` |
| 4 | `$079044` | `$14A` |
| 5 | `$07905E` | `$14B` |
| 6 | `$07909A` | `$14C` |
| 7 | `$0790BA` | `$14D` |
| 8 | `$0790D4` | `$14E` |
| 9 | `$0790EE` | `$14F` |
| 10 | `$079120` | `$150` |
| 11 | `$07914E` | `$187` |
| 12 | `$079188` | `$151` |
| 13 | `$0791FA` | `$182` |
| 14 | `$079250` | `$152` |
| 15 | `$079292` | `$153` |
| 16 | `$0792AC` | `$154` |
| 17 | `$0792C6` | `$155` |
| 18 | `$0792FE` | `$156` |
| 19 | `$079348` | `$157` |
| 20 | `$079362` | `$158` |
| 21 | `$079390` | `$159` |
| 22 | `$0793AA` | `$15A` |
| 23 | `$07942E` | `$188` |
| 24 | `$079492` | `$15D` |
| 25 | `$0794CA` | `$15F` |
| 26 | `$07951A` | `$160` |
| 27 | `$079534` | `$161` |
| 28 | `$07954E` | `$162` |
| 29 | `$079568` | `$163` |
| 30 | `$0795AE` | `$164` |
| 31 | `$0795C8` | `$189` |
| 32 | `$0795E2` | `$165` |
| 33 | `$079624` | `$166` |
| 34 | `$07963E` | `$167` |
| 35 | `$07966C` | `$168` |
| 36 | `$0796A8` | `$169` |
| 37 | `$0796FC` | `$16A` |
| 38 | `$079746` | `$16B` |
| 39 | `$079760` | `$16C` |
| 40 | `$07977A` | `$16D` |
| 41 | `$0797F4` | `$16E` |
| 42 | `$07980E` | `$16F` |
| 43 | `$079832` | `$170` |
| 44 | `$079884` | `$171` |
| 45 | `$0798FE` | `$173` |
| 46 | `$07997E` | `$175` |
| 47 | `$0799FE` | `$177` |
| 48 | `$079A7E` | `$179` |
| 49 | `$079B04` | `$17C` |
| 50 | `$079B84` | `$17E` |

The destroy calls are stack-pop operations (`Panel_Destroy` with no literal
ID), not a guessed panel identity. Their call offsets are:

```
$079176 $0791A6 $0791BC $0791D2 $0791E8
$07926E $079274 $07927A $079280
$07931C $079322 $079328 $07932E
$079404 $07940A $079410 $079416 $07941C
$07946A $079480
$0794FC $079502 $079508
$07959A $0795A0 $0795A6
$079600 $079606 $07960C $079612
$07968A $079690 $079696
$079738 $07973E
$0797B6 $0797CC $0797E2
$0798C8 $0798DE
$079948 $07995E
$0799C8 $0799DE
$079A48 $079A5E
$079AC8 $079ACE $079AE4
$079B4E $079B64
```

The source's “destroy all” runs are therefore represented as repeated
`PanelDestroyLast` records, preserving the retail stack and the intervening
DMA/wait order. The pre-panel window destroys at `$078FC0` and `$078FCC` are
different: they are `Window_Destroy`, not panel operations.

## Every explicit wait

`VInt_PrepareLoop` is a `dbra` loop. The typed count is the corrected frame
count (`raw d0 + 1`), not the immediate copied from the source. The following
is the complete wait census for the normal path; the bare VInt and DMA loop at
`$079866..$07986E` are called out separately because they have no immediate
wait word.

| ROM offset | Raw `d0` | Typed frames | ROM offset | Raw `d0` | Typed frames |
|---|---:|---:|---|---:|---:|
| `$078FDC` | `$77` | 120 | `$07900A` | `$EF` | 240 |
| `$079024` | `$81` | 130 | `$07903E` | `$31` | 50 |
| `$079058` | `$31` | 50 | `$079072` | `$27` | 40 |
| `$079094` | `$77` | 120 | `$0790B4` | `$77` | 120 |
| `$0790CE` | `$77` | 120 | `$0790E8` | `$3B` | 60 |
| `$079102` | `$13` | 20 | `$07911A` | `$3B` | 60 |
| `$079134` | `$1D` | 30 | `$079182` | `$13` | 20 |
| `$07919C` | `$EF` | 240 | `$0791B2` | `$09` | 10 |
| `$0791C8` | `$09` | 10 | `$0791DE` | `$09` | 10 |
| `$0791F4` | `$B3` | 180 | `$07920E` | `$13` | 20 |
| `$07922C` | `$77` | 120 | `$07924A` | `$13` | 20 |
| `$079264` | `$B3` | 180 | `$07928C` | `$1D` | 30 |
| `$0792A6` | `$59` | 90 | `$0792C0` | `$C7` | 200 |
| `$0792DA` | `$B3` | 180 | `$0792F8` | `$09` | 10 |
| `$079312` | `$EF` | 240 | `$07933A` | `$3B` | 60 |
| `$07935C` | `$59` | 90 | `$07938A` | `$1D` | 30 |
| `$0793A4` | `$59` | 90 | `$0793BE` | `$13` | 20 |
| `$0793DC` | `$3B` | 60 | `$0793FA` | `$77` | 120 |
| `$079428` | `$3B` | 60 | `$079442` | `$13` | 20 |
| `$079460` | `$1D` | 30 | `$079476` | `$09` | 10 |
| `$07948C` | `$3B` | 60 | `$0794A6` | `$3B` | 60 |
| `$0794C4` | `$3B` | 60 | `$0794DE` | `$3B` | 60 |
| `$079514` | `$3B` | 60 | `$07952E` | `$1D` | 30 |
| `$079548` | `$1D` | 30 | `$079562` | `$77` | 120 |
| `$079590` | `$9F` | 160 | `$0795C2` | `$1D` | 30 |
| `$0795DC` | `$77` | 120 | `$0795F6` | `$77` | 120 |
| `$07961E` | `$3B` | 60 | `$079638` | `$1D` | 30 |
| `$079666` | `$3B` | 60 | `$079680` | `$77` | 120 |
| `$0796A2` | `$3B` | 60 | `$0796BC` | `$77` | 120 |
| `$0796F6` | `$1D` | 30 | `$079710` | `$13` | 20 |
| `$07972E` | `$9F` | 160 | `$07975A` | `$1D` | 30 |
| `$079774` | `$1D` | 30 | `$07978E` | `$3B` | 60 |
| `$0797AC` | `$77` | 120 | `$0797C2` | `$09` | 10 |
| `$0797D8` | `$09` | 10 | `$0797EE` | `$1D` | 30 |
| `$079808` | `$13` | 20 | `$079822` | `$12B` | 300 |
| `$07985C` | `$63` | 100 | `$079866` | bare VInt | 1 |
| `$07986C` | `$3B` DMA loop | 60 | `$0798B2` | `$1D` | 30 |
| `$0798D4` | `$1D` | 30 | `$0798EA` | `$3B` | 60 |
| `$079932` | `$1D` | 30 | `$079954` | `$1D` | 30 |
| `$07996A` | `$3B` | 60 | `$0799B2` | `$1D` | 30 |
| `$0799D4` | `$1D` | 30 | `$0799EA` | `$3B` | 60 |
| `$079A32` | `$1D` | 30 | `$079A54` | `$1D` | 30 |
| `$079A6A` | `$3B` | 60 | `$079AB2` | `$1D` | 30 |
| `$079ADA` | `$1D` | 30 | `$079AF0` | `$3B` | 60 |
| `$079B38` | `$1D` | 30 | `$079B5A` | `$1D` | 30 |
| `$079B70` | `$3B` | 60 | `$079CAE` | `$B3` | 180 |
| `$079CC0` | `$B3` | 180 | `$079CFC` | `$3B` | 60 |

## Dialogue, palette and staff-roll transitions

| ROM offset | Retail bytes | Typed record |
|---|---|---|
| `$07907C..$07908A` | entry `$0A`, `Event_GetAndRunDialogue4` | `RunDialogue(10, Ending)` |
| `$07910C..$079114` | entry `$0B`, `Event_GetAndRunDialogue4` | `RunDialogue(11, Ending)` |
| `$07913E..$0791E8` | repeated `popdlg` / `Event_RunDialogue4` resumes between panels | `RunDialogueResumeWithWindow(Ending)` |
| `$079218..$07924E` | two more saved-dialogue resumes around panel `$182` | same typed resume |
| `$0792E4..$0797E2` | saved dialogue resumes interleaved with the story-panel stream | same typed resume |
| `$0798A4..$0798AC` | entry `$0C`, `Event_GetAndRunDialogue4` | `RunDialogue(12, Ending)` |
| `$079C16..$079C88` | staff entries `$12`, `$13`, `$14`, `$15`; `RunText2` to `$FFFF8406`, `$8586`, `$8706`, `$8886`; DMA target `$041682` | four `DrawTextToPlane` records |
| `$079C8E..$079CAD` | on each frame whose `Main_Frame_Count` low byte `& 7` is zero, `subi.w #$222` from `Palette_Table_Buffer+$5E`; a zero result ends the loop unstored | `EndingStaffRollFadeOut` |
| `$079CAE..$079CC5` | `VInt_PrepareLoop($B3)`, `Music_StaffRoll` (`$AE`) to `Sound_Index`, `VInt_PrepareLoop($B3)` | `WaitFrames(180)`, `PlaySound($AE)`, `WaitFrames(180)` |
| `$079CCA..$079CED` | the same word up by `addi.w #$222`; a sum with bit `$C` set ends the loop unstored | `EndingStaffRollFadeIn` |
| `$079CEE..$079CF9` | `ClearPlanes_A_B_Buf`, `DMAPlanes_VInt` | `ClearPlanes`, `DmaPlanes` |
| `$079CFA..$079D0B` | `moveq #$3B, d7`: `loc_58666` then `VInt_Prepare`, 60 frames | `PaletteRestoreTone(60)`, then `WaitFrames(60)` |

The final story panel `$17E` uses palette mode 5 while its dialogue resumes;
the source then switches to mode `$0F`, stops music (`$FE`), raises the palette
for 60 frames (`$079BD2..$079BE3`: `PaletteIncreaseTone(60)`, then `WaitFrames(60)`), clears the palette scratch and both planes, and draws the four
staff entries. Those are separate typed operations, not an inferred “fade to
credits.”

## Credits renderer (`$079D0C`)

The raw inputs are carried by [`presentation/credits.json`](../EXTRACTION.md#credits-pack-contract).
The consumer validates their identities, dimensions, tile references and text/command
terminators before starting a runtime. `rust/psiv-runtime/src/credits.rs` runs
the retail state machine (`TextCounter`, `$FFFFED92`, `FadeControl`,
`CredText_A`/`B`, `$FFFFECF2`, fixed-point `Camera_Y_Pos_FG`/`BG`, scratch-RAM
row copies, `CreditCommands1`/`2`, `LoadWindowTiles` extra `DMAPlane_A_VInt`
frame, `RunText2` VRAM slots and `CreditsFadeInOut`).

`CreditsCompositor` in `rust/psiv-frame/src/credits.rs` takes the runtime's
`EndingCreditsView` and live CRAM words. It composites Plane A over Plane B
into a 320×224 RGBA8 buffer with Mega Drive priority and VDP `$8B04` 2-cell
column scroll. Plane A reads the two 8×8 halves of each `RunText2` glyph
from its assigned slots. Plane B reads the packed art at the same indices.
`rust/psiv-frame/src/stage_plane.rs` decodes the font PNG through `HostArtSource`,
refreshes the shared stage surface on first display or a change in view revision
or CRAM words, and `rust/psiv-godot/src/stage_plane.rs` uploads that single
`StagePlane` (`z = 550`) texture.

The shortcut and the normal path meet here. The routine is a real tile/plane
renderer, not a bitmap placeholder:

| ROM offset / data | Retail operation | Typed record |
|---|---|---|
| `$079D0C` | `InitVRAMAndCRAM`, at the normal/held-Menu join | `InitVramAndCram` |
| `$079D12` onward | clear `TextCounter`, credit counters and FG camera; set BG camera Y `$FF20` | `EndingCreditsAssets` prelude |
| `$1DE278` -> VRAM `$2000` | Kos-decompress small planet | asset field |
| `$1DEA48` -> VRAM `$4000` | Kos-decompress large planet | asset field |
| `$07A26C` / `$2A3350` -> tile `$07C0` | read the credit-font tile command table and upload `ArtNem_CreditFont` | asset field |
| `$1DF09C` -> `$FFFF1000` | Enigma mapping, base tile `$0100`, 16×28 cells | stage 1 source |
| `$1DF17C` -> `$FFFF1380` | Enigma mapping, base tile `$0100`, 16×28 cells | stage support data |
| `$1DF294` -> `$FFFF1700` | Enigma mapping, base tile `$0100`, 16×28 cells | stage support data |
| `$1DF3E0` -> `$FFFF1A80` and `$FFFF1E00` | Enigma mapping, base tile `$0100`, 16×28 cells, copied twice | stage support data |
| `$1DF4C2` -> `$FFFF2000` | Enigma mapping, base tile `$2200`, 16×28 cells | stages 2 and 3 source |
| `$079E70` | `Pal_FadeIn`, after the initial plane upload, before stage 1 | `FadeIn` |
| `$079E76..$079F14` | stage 1: `TextCounter` terminal `$380`, BG step `$2000`, source `$FFFF1000`, Plane B, command table `$07A522` | `EndingCreditsStage(1)` |
| `$079F26..$079FCE` | stage 2: terminal `$400`, FG step `$2000`, BG step `$1000`, source `$FFFF2000`, Plane A, commands `$07A522` | `EndingCreditsStage(2)` |
| `$079FAE..$07A086` | stage 3: terminal `$480`, same camera steps/source/plane, commands `$07A548` | `EndingCreditsStage(3)` |
| `$07A0A6..$07A0F9` | fourteen steps, each on a frame whose `Main_Frame_Count & 7` is zero: eight words from `$07A274` word `d5` (14 down to 1) to `Palette_Table_Buffer+$24`, and from step 9 two words from `$07A2A0` byte `4 * (d6 - 9)` to `+$3C` | `EndingCreditsPaletteRamp` |
| `$07A0FA..$07A10B` | palette increase-tone loop, raw `$3B` | `PaletteIncreaseTone(60)`, then `WaitFrames(60)` |

### Palette state and the remaining drawing gaps

The CRAM model (`rust/psiv-runtime/src/cram/ending.rs`, arithmetic in
`psiv_core::palette`) runs the staff roll's and the credits' palette loops
([#638](https://github.com/TusanHomichi/PSIV/issues/638)):

- Each staff loop steps word `$2F` on the frames whose count `& 7` is zero,
  from whatever phase the loop starts on, and holds the scene on the palette
  wait until the frame of its terminal test, which stores nothing and spends
  no frame. From the second tone loop's white, the fade out stores
  `$0CCC..$0222` (six stores; `$0000` is never written), and the fade in
  stores `$0444..$0EEE` (six; `$1110` is never written). The
  `subi.w`/`addi.w` arithmetic is word-wide: a word below `$222` borrows
  through bit 15.
- The sixty-frame restore steps every word toward `Palette_Table_Buffer_2`,
  which `$079BE4..$079BED` cleared (`trap #0`), so the staff roll ends black.
- The ramp writes its fourteen steps from the pack's `$07A274` (22 words)
  and `$07A2A0` (10 words), and spends the frames up to and including its
  fourteenth step's. So the third tone loop (`$07A0FA`) starts from the
  ramp's last words in line 1 over the credits entry palette, not from the
  second loop's white.

The four staff entries now use the shared `RunText2` plane-text consumer and
software rasterizer in [psiv-frame](../../rust/psiv-frame/src/text_plane.rs).
It selects the glyph halves, destinations and palette lines, advances the
opening crawl's fade, tracks redraw state and rasterizes the 320×224 plane.
The [Godot stage bridge](../../rust/psiv-godot/src/stage_plane.rs) uploads
that composed `StagePlane` surface through `PlaneTexture`. The staff entries' buffer
origins are tile column 3, rows 8/11/14/17: pixels `(24,64)`, `(24,88)`,
`(24,112)` and `(24,136)` in the 320×224 surface. The `vram` field is
`RunText2`’s d3 tile/attribute word, not a screen address: `$C100/$C180/$C200/
$C280` select line 2 and separate 64-pattern allocations. The retail 8×16
font draws index 15 through live CRAM word `$2F`, including both staff
loops. Text cells and clears are staged until `DmaPlanes`; the fourth entry
has its own transfer before the fade out. The opening uses this same cell
and pattern path with its own column-5 destinations and tile words.

The two Python launchers select a scene in `psiv-native-verify ending`.
Both commands regenerate the pinned references, launch the matching Godot
driver, and check the capture times, palette, viewport and image digests.
Each fixture uses explicit RAM patches to reach the ending. The campaign
ledger covers ordinary play through the ending.

- `python3 tools/verify_ending_staff.py` runs `psiv-native-verify ending staff`.
  It checks six samples from tape 47 in the 256×88 staff rectangle at (24,64).
  The cleared staff image must differ from frame 42,525 during the fade.
- `python3 tools/verify_ending_credits.py` runs `psiv-native-verify ending credits`.
  It checks eight full 320×224 frames from tape 48 across the three credits
  stages, including two-cell column scroll, the 14-step palette ramp and the
  third `PaletteIncreaseTone(60)` loop. The untoned baseline must differ from
  the rising palette at frame 53,230.

Each run keeps its receipts under `build/ending-<scene>/<UTC>/`. Pass
`--receipt-dir` to choose a fresh directory.

The [phase targets](../../rust/psiv-data/src/ending.rs) pair each label with
the expected palette and plane state. The [ending probe](../../rust/psiv-frame/src/harness/ending.rs)
reads them after each completed presentation tick in a single session. It
waits for four visible staff transfers and samples the first clear. The
final credits sample requires live white CRAM with no transition cover.
Every tick must observe an emitted frame on the same presenter. A fresh
presenter, field reset or pack reload cannot fill a gap.

The [Bevy capture host](../../bevy/src/capture/ending.rs) samples these
completed ticks and reads back the live 320×224 planes once per phase. It
writes the labelled PNGs, then the observations in `captures.json` and
finally a receipt with adapter details and RGB hashes. The ordinary shot
schedule still captures before the input tick. To capture the staff roll
locally with a software Vulkan adapter, run from the repository root with
the private runtime pack and a clean environment. For credits, use a fresh
directory and substitute `credits` for `staff`.

```bash
out=$(mktemp -d)
mkdir -m 700 "$out/saves"
env -u PSIV_SETTINGS -u PSIV_DEBUG_SHOT_SCHEDULE \
  PSIV_RUNTIME_PACK="$PWD/runtime-pack" PSIV_SAVE_DIR="$out/saves" \
  PSIV_DEBUG_EVENT=0x8021 \
  cargo run --locked --manifest-path bevy/Cargo.toml --bin psiv-bevy-capture -- \
    --ending staff --receipt "$out/bevy.json"
```

To verify the readbacks, build `psiv-native-verify` and `psiv-bevy-capture`
from the same checkout as for [scheduled captures](../development/verification.md#compare-bevy-captures).
Use the local oracle inputs and software Vulkan environment. Each command
below regenerates its pinned reference frames before starting a fresh host.

```bash
host="$PWD/bevy/target/debug/psiv-bevy-capture"
rust/target/debug/psiv-native-verify ending staff --backend bevy --bevy-host "$host"
rust/target/debug/psiv-native-verify ending credits --backend bevy --bevy-host "$host"
```

Keep `bevy.json`, `captures.json`, the PNGs and `oracle/` with
`comparisons.json` and `receipt.json`. The verifier checks each tick and
phase, confirms that the pixels match the host's RGB hash, then compares
the same image with its pinned reference. It also checks that the cleared
staff and the untoned credits baseline differ from their deliberately
mismatched references. Each host gets a fresh empty save directory.

Godot remains the default. Its 1280×800 viewport, extension and exit
checks apply only to Godot. Bevy reads the 320×224 game plane and records
the host executable, pack and adapter identities.

The [software comparison](../../rust/psiv-native-verify/src/ending_compose.rs)
starts event `$8021` on tick 30 and runs both probes through the sequence.
It uses the same phase checks, PNG hashes and regions as the native runs. It
checks the six staff samples only inside the 256×88 rectangle at (24,64)
and all eight credits samples across the full 320×224 frame. Each comparison
requires complete coverage, zero error and no differing pixels. A second
presenter skips intermediate draws and must produce the same frame.

After generating both capture sets, run the strict check from the repository root.

```sh
PSIV_REQUIRE_ORACLE=1 cargo test --locked --manifest-path rust/Cargo.toml \
  -p psiv-native-verify --lib ending_compose -- --nocapture
```

By default the test reads the latest `oracle` directory under each of
`build/ending-staff` and `build/ending-credits`. Set
`PSIV_ENDING_STAFF_ORACLE_DIR` and `PSIV_ENDING_CREDITS_ORACLE_DIR` to
choose specific directories. Selecting either directory requires the local
runtime pack. Strict mode requires the pack and both sets. With no explicit
selection, the ordinary workspace suite can run with absent inputs.
An invalid explicit path or a digest mismatch always fails.

Remaining boundary notes:

- The held-Menu entry shortcut (`$078F4A..$078F50`) remains documented rather
  than wired to a separate scene-entry input.
- Native `RunText2` does not simulate 68000 lag frames that do not increment
  `Main_Frame_Count`, so credits visual checks match on retail state
  (`stage`, `TextCounter`, scroll registers and CRAM words) rather than raw
  wall-clock frame count ([#608](https://github.com/TusanHomichi/PSIV/issues/608)).

The typed stage records retain the terminal counters, camera increments, RAM
source and command-table addresses. They do not claim that a generic sprite
scroller is equivalent to the retail plane map loops.

## Final Termi field and the actual end

| ROM offset | Retail bytes | Typed record |
|---|---|---|
| `$07A13A..$07A15E` | load map `$07B`, previous map `$FFFF`, start `$36,$28`, facing down, align 0; clear map-load bit 3; `RefreshMap` | `LoadMap` |
| `$07A164..$07A1A6` | clear `Character_1` `$FFFFC000` (0x50 longwords), secondary `$FFFFC300` (0x70), scratch `$FFFFC540` (0x10); rebuild Plane A/B, width `$18`, height `$1C`, flags `$8002` | `EndingFinaleFieldPrep` |
| `$07A1A6` | copy 64 words `$FFFFFB00` -> `$FFFFFB80` | `PaletteCopy` |
| `$07A1C4` | fill 64 words at `$FFFFFB00` with `$0EEE` | `PaletteCopy` (fill) |
| `$07A1E0..$07A20E` | upload `ArtNem_Fin` `$1DEEB8` to tile `$580`; Enigma map `$1DF52C` -> VRAM `$C580`; palette `$1DF59A` -> Palette 2 line 3 | `EndingFinale` |
| `$07A218..$07A21E` | raw `$27` lightning loop, corrected 40 frames | `EndingFinale.lightning_frames` |
| `$07A228..$07A25A` | update field objects and wait for `ButtonStart` | `WaitForStart` |
| `$07A25A` | write `Game_Cleared_Flag` at `$200035` to 1, set mode `$03`, run palette variable fade out, jump main loop | `MarkGameCleared`, final fade, `End` |

The runtime therefore proves both edges: it exposes `WaitForStart` and only
then latches `GameCleared`. The session owns the gate: a Start press while the
scene waits there (`btst #ButtonStart, (Joypad_Pressed).w`, `ps4.asm:159093-159099`)
becomes the scene's continue input, so the headless route's last chapter
presses Start exactly as a player does and then claims `game_cleared`. The
session writes the cleared byte into the existing slots' common header at the
gate (`$200035`, retail's own write, see [save format](../camp/SAVE_FORMAT.md)),
and the final save carries it too; a fresh process that CONTINUEs that save
reads the cleared state again. The test also asserts `$E8`, Termi `$07B`
and the `$17E` panel, and never pretends that the credits are gameplay
dialogue.

## Census

The ending's transcription is 408 ops, and its 50 post-battle panels are
among the pack's 228 presentation panel records.

The remaining direct Raja/Gyuna, Rykros travel gate, guild, Alys tower and
fifth-character controls are audited in [88](88_RetailBoundaries.md). Their
input/roster state machines are not silently flattened into this linear
presentation record.
