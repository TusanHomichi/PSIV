# Transitions decoded from retail

This is the frame evidence and renderer contract for state changes in the
Godot field. The oracle PNGs are Genesis Plus GX output at 320x224; they are
the authority for timing and shape. The renderer uses quantized `ColorRect`
covers because the Godot presentation layer has no Genesis CRAM buffer to
rewrite. The cover levels are discrete, never a continuous alpha tween.

## Evidence captures

All captures below came from `oracle/tapes/07_first_battle.tape`, except the
game-start sequence from `oracle/tapes/01_newgame_to_first_control.tape`. Each pair is a
durable 320x224 PNG under `oracle/frames/transitions/`.

| transition | before | after / transition state |
| --- | --- | --- |
| doorway, map `$14 -> $13`, frame 13079 | [frame 13079](../../oracle/frames/transitions/doorway_before.png) | [frame 13159](../../oracle/frames/transitions/doorway_after.png) |
| battle entry, encounter fire, frame 24790 | [frame 24790](../../oracle/frames/transitions/battle_before.png) | [frame 24850](../../oracle/frames/transitions/battle_after.png) |
| cutscene start `$8001`, frame 8438 | [frame 8438](../../oracle/frames/transitions/scene_start_before.png) | [frame 8451](../../oracle/frames/transitions/scene_start_after.png) |
| cutscene end, frame 10670 | [frame 10670](../../oracle/frames/transitions/scene_end_before.png) | [frame 10686](../../oracle/frames/transitions/scene_end_after.png) |
| title hand-off, frame 879 | [frame 879](../../oracle/frames/transitions/game_start_before.png) | [frame 898](../../oracle/frames/transitions/game_start_after.png) |

The CSV state changes anchor the important boundaries:

- encounter setup starts at `game_mode_routine=0x14`, frame **24777**;
- the first battle-mode change is frame **24794**;
- the doorway map-index changes are frames **8001**, **13079**, **17545**,
  **18241**, and **23761**;
- the `$8001` scene is active from the principal sequence around frame
  **8437** through the map-load boundary at frame **10693**.

## Retail palette vocabulary

The fade ramps are CRAM steps, not linear compositing. The common field ramp
is visible as approximately:

```text
(238,206,139)  full palette
(205,170, 98)
(172,137, 65)
(139,101, 32)
( 98, 68,  0)
( 65, 32,  0)
( 32,  0,  0)
(  0,  0,  0)  black
```

Each changed level is held for two frames. `psiv_frame::transitions` represents the
seven increments as integer levels `0..=7`. Each intermediate black cover
uses the same 256 rounded channel values in software, in the Godot screen
shader and on Bevy uploads. Bevy maps the backdrop and the covered planes
from their original bytes, preserving alpha. A doorway leaves the stage
alone. A scene fade includes it. Windows remain above both. A held level
can reuse the textures, and clearing the cover restores the original colours.

Bevy applies poison, display blanking and above-window covers in a final
[camera pass](../../bevy/src/live_planes/screen.wgsl). The camera works
in sRGB byte space. A translucent fill multiplies each source and destination
byte by its weight, adds both products and rounds once. The band coordinates
are relative to the game viewport, so a resize leaves the margins untouched.

The black transfer approximates a palette change. Live palette fades still use the CRAM
model. For translucent mod art the Bevy sprite blend runs after this
transfer, so the exact-byte check on the opaque field does not establish
parity for partially transparent overlays.

## Doorway fade-through-black

`MapChanged` carries `WarpTrigger`. The renderer starts this transition only
for `WarpTrigger::MapChange`; ordinary-ground map changes still load directly.
That distinction is already authoritative in the runtime event and avoids
making every map edge look like a doorway.

At map-index change **N** (the 13079 crossing is the clearest sample):

| frames | retail observation |
| --- | --- |
| N | full old-map palette |
| N+1..N+12 | six CRAM-darkening levels, two frames each |
| N+13 | black |
| N+14..N+67 | black hold |
| N+68..N+79 | six reverse levels, two frames each |
| N+80 | full new-map palette |

That is **13 frames out, 54 black-hold frames, and 13 frames in**: 80 frame
ages from the map-change boundary. The renderer state is `Doorway`, with the
new map loaded underneath the cover before the fade begins. At the six
partial levels the shader reads the underlying field and looks up each
channel in the shared table. A fixed-function alpha blend on the
compatibility driver could differ by one step. The screen read stays on
the game canvas, below the optional playfield filter.

## Battle-entry effect

The encounter is a **white flash and palette reveal**, not a swirl. Consecutive
frames around the encounter fire show:

- field art remains present through roughly **24779**;
- brightness ramps toward uniform white from **24780** through **24793**;
- the screen is a uniform `(238,238,238)` white hold at **24794..24821**,
  **28 frames**;
- the battle background and enemies appear while the white ramp reverses at
  **24822..24834**, in two-frame palette steps;
- battle art is settled at **24835**; the battle UI builds afterward: the
  name's first two cells at **24842**, whole name at **24847**, and whole
  command window at **24857**. These consecutive captures refine the older
  five-frame samples; the [battle opening](../battle/BATTLE_COMMAND_UI.md#the-battle-opening)
  records the counted frames and lag.

The runtime runs the entry before starting the battle or rolling its opening
priority (#678). `FieldRoutine_Battle` (`ps4.asm:117926`) stops the music and
spends a `VInt_Prepare`, then `loc_584EE` runs fifteen band passes and
`loc_585C8` enters `GameMode_LoadBattle` (`ps4.asm:9911`). The latter loads the
stage under `$EEE`, fades from white (`loc_6B20`) and calls `loc_B62A` only
at the end (`ps4.asm:10043`).

Tape 07's `--groups rng` CSV measures the schedule from fire **24777**
(`main_frame_count=23912`) to the opening seed-word rotation on **24840**
(`589A9843 -> 2C4D9843`, count still **23949**):

| frames | count | work |
| --- | ---: | --- |
| 24778..24796 | 19 | field arm and first load frame |
| 24797..24819 | 0 | 23 stage-load lag frames |
| 24820..24837 | 18 | white frame, fade and sweep |
| 24838..24840 | 0 | 3 lag frames, including the opening roll |

That is **63 frames after fire, 37 counted and 26 lag**. The seed also
rotates during stage setup on 24807 (`6EA56A13 -> B7526A13`); that is not
`loc_B62A`'s opening priority: `Battle_SetupEnemyData` (`ps4.asm:11870`)
selects the formation there. The port still selects the formation on the
encounter-fire frame, before the entry, and uses the documented [battle RNG surrogate](../RUNTIME_DESIGN.md#rng-design).

The runtime drives both encounter and event entry in `battle_entry.rs`.
The shell presents the uniform CRAM screens as `TransitionKind::Screen`
and the expanding plane-A band as `TransitionKind::Band`. For event entry,
#702 implemented the fifteen bands from `loc_58498` (`EventBattleBand`)
and `Pal_IncreaseTone` (`increase_tone`) described in #665. The path at
`loc_58482` runs forty tone frames without a band. Random encounters
(`loc_584EE`) still omit the field bands and tone before the white hold.

Both paths prepare the stage in `PreparedBattle` and expose a
`BattleLoadView` for the two-plane sweep, nibble-stepped palette and
settled stage before `loc_B62A` rolls (#679, implemented in #703).
The drawing code now lives in `psiv_frame::battle::loading` (#935).
The `encounter-*` pairs certify the white hold at 24794 and 24810 and
the first uniform fade steps at 24822 and 24824. They cover the full
320×224 frame. Later sweep frames are outside those pairs.
Stage-load lag varies with decompression. For all formations the port
uses tape 07's 23 frames for encounters and tape 45's 37 for event
battles ([source notes](../source-notes/README.md)).
Event entry's own measurements and certified pairs are in
[95_FractOozeFound.md](../scenes/95_FractOozeFound.md#the-battles-entry-663).

## Scene start and end

The high-bit principal cutscene `$8001` is the clean full-screen scene sample.
At its start, the field palette changes in two-frame steps from **8439** to
black at **8451**; the dialogue window first appears over black at **8474**.
The renderer uses a **13-frame black ramp followed by a 23-frame black hold**
for `SceneStart` (37 frame ages from the scene hand-off). The cover sits below
the dialogue window so scene text can remain visible once it opens.

At scene end, the retail composition fades out through **10685**, reaches
black at **10686**, and holds through **10734**. The map load boundary is
frame **10693**. The reverse ramp starts at **10735**, advances every two
frames, and is full at **10747**; field mode resumes at **10748**. That is
`FieldRoutine_Cutscene`'s zero return running `GameMode_LoadFieldMap`
(`docs/scenes/FIELD_RELOAD.md`): 55 frames from the load boundary to control,
42 black and the 13-step ramp of `Pal_FadeIn`'s 16. The pre-10693 fade is the
retail scene's `InitVramAndCram` work, which the runtime deliberately exposes
only as the scene boundary.

The runtime owns those frames and the shell draws only what it emits: one
`PresentationOp::FieldReload { setup, fade }` where the load begins, drawn as a
single `SceneFadeIn` of `setup + fade` frames (black, then the ramp), and
`SceneEnded` on the frame control returns. The shell's old `SceneEnd` stand-in
(a fixed 55-frame cover started at `SceneEnded`) is retired; it would have
blacked the screen out a second time. For the principal `setup` is 39 and
`fade` 16, which is the 42 + 13 above.

The ordinary Alys interaction is different: it has the retail dialogue-window
open/close treatment (small window around 7175, full window by 7190, closing
around 7470) and no full-screen palette fade. That path remains owned by the
dialogue renderer; it is not mislabeled as a scene-wide fade here.

## Game start screen-wipe

The title hand-off sample shows the existing title window shrinking for
**eight frames, 880..887**, followed by a stepped title-image fade for
**ten frames, 888..897**; the screen is black at **898**. At the handoff the client
releases the title. It uses a black-to-field reveal with the same eight
centred steps and keeps the transition active for **18 frames**. The field
has no visible cover during the remaining ten. The
[deviation](../source-notes/README.md#other-recorded-deviations) applies to
this boundary. The [title picture](../scenes/SOFTWARE_FRAME.md#the-title)
has its own comparison before the handoff.

## Implementation

- [`psiv_frame::transitions`](../../rust/psiv-frame/src/transitions.rs) owns
  the frame ages, palette levels, doorway takeover and cover geometry. On
  the retail surface each startup tick opens another 40 columns and 28 rows.
  Reading the current visual leaves its age unchanged.
- [`FieldDisplay`](../../rust/psiv-frame/src/display.rs) advances with the
  field animation clock before events. It handles the doorway, teleport,
  palette takeover, battle entry, defeat and one-step poison flash. A
  reload replaces the doorway cover in the same event batch.
- [The presenter](../../rust/psiv-frame/src/display/overlays.rs) selects
  visible covers for both hosts. The shared `ContentPlane` order puts
  doorway fades below the battle stage. Entering battle hides a retained
  field cover while its clock continues. A scene fade still covers the stage.
  `InitVramAndCram` hides the map and actors, leaving a separate scene
  picture eligible to draw.
- [Godot](../../rust/psiv-godot/src/display.rs)
  places the cover, flash and blanking rectangles together after applying
  camera zoom and framing. The wipe opens across the visible game field.
  Only the widescreen option can extend it. Rounding the outer half-size
  up before placing the rectangles keeps fractional margins off the
  aperture at 3× zoom. The overlay uses the shared `CoverPlane::z_index`
  and `TransitionVisual::fill` for layer order and flash attenuation.
  [`transitions.rs`](../../rust/psiv-godot/src/transitions.rs) supplies the
  Godot shader for the partial black steps.

See the [observed field](../scenes/SOFTWARE_FRAME.md#the-observed-field)
for pixel coverage and the sandbox comparison. Run
`cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test transitions --test software_frame`
and `cargo test --manifest-path rust/Cargo.toml -p psiv-godot --lib field_overlay`.
