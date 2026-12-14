# The software frame

`psiv-frame` ([#886](https://github.com/TusanHomichi/PSIV/issues/886)) is the
engine-free renderer: it draws retail 320x224 pixels from the native session
and the pack under `cargo test`, and these checks compare them with the
oracle's frames. [Scene presentation](SCENE_PRESENTATION.md) owns the
certified pairs and the capture doctrine they reuse.

The frame tests pin the source PNG and, separately, the SHA-256 of the
full decoded RGB24 image for each oracle frame. The decoded pin uses the
shared `kit-oracle` receipt. `psiv-compare` owns PNG decoding, normalization
to the retail screen and region parsing. The kit checks lengths and shapes
before computing the first differing pixel or the regional RMSE. Matching
the full reference pin verifies the decoder. The software comparison still
covers only the regions drawn and checked below.

## The title

`Renderer::render` covers the whole 320×224 screen at the title.
[`TitleArt`](../../rust/psiv-frame/src/title.rs) draws the background
transfer, logo, subtitle, prompt, copyright and menus at the session's
phase and cursor. The latest available sample for each picture is a
function of elapsed time. Skipping a draw or asking twice leaves the
result unchanged. The prompt uses the mounted cycle, including the
client's full-range expansion of the three-bit channels.

The software frame includes the solid background behind the title.
Godot extends that background to the viewport and applies the same
two fade levels when presenting the plane. Device rounding during a
fade can differ from a single RGB24 rounding. The slot detail card and
mod picker belong to the optional shell UI. Replacement images use the
same screen clip as the retail plane. A malformed mounted replay picture
fails to decode. An absent sample holds the preceding picture.

Run `cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test oracle_title -- --nocapture`
with the [title capture](TITLE_BOOT.md#exact-frame-certification).
The session reaches the hold from power-on without a button press.
Tick 480 matches every pixel of frame 450. The test rejects the last
transfer tick and identifies a changed last channel at (319,223).
The source-only tests exercise the fade, sparse replays, menu cursor,
Sound Test and prompt with synthetic and sandbox art.

## The dialogue window

The frame draws the field dialogue window from the native session and the
pack. It uses the window, font, portrait and arrow art, the runtime’s
`dialogue_view` and CRAM line 2. `DialoguePlane` draws a transparent
320×224 surface from the mounted RGBA sheets. The indexed verifier
and this plane share the drawing order, atlas, offsets and source
rectangles. The client decodes custom images, uploads one texture and
applies its live window shader. It can recolour a held page without a
redraw. A missing portrait leaves its rectangle clear. An invalid
source rectangle refuses the draw. Translucent replacement art blends
into the plane in straight alpha before the shader runs. A blend that
produces a palette colour may therefore recolour differently from the
old shader applied to individual tiles.

Only the portraits requested by the current pack occupy the growing
Rust cache. The native memory probe counts those sheets against the
pack limit and tracks the one reusable Godot texture separately.

`rust/psiv-frame/tests/oracle_window.rs` plays the `retained-window-page`
fixture headless: the event starts before session frame 30, `RetailPace`
dismisses pages as `PSIV_DEBUG_RETAIL_PACE` does, and the session stops where
certify's tick 511 shows it: its `main_frame_count` is pinned to the native
state dump's at that tick. It then compares two regions of frame 7797,
through `psiv-compare`'s `region_rmse` and `first_mismatch`: the window
`(24,160)` 272x48 and the portrait `(40,104)` 48x48. At that hold the
mounted RGBA pixels before the shader also match both regions exactly.
The indexed comparisons give `rmse=0`, and a
pixel perturbed in each region is reported as the first mismatch at that
pixel. The test skips if the local pack or frame is missing. Other errors
reading the frame fail the test.

The regions matched at ticks 509 through 514. At tick 505 the text was
still typing and the regions differed. At 515, the battle entry band's
first pass (`event-battle-band-first`), the slice drew no window.

On a fresh checkout the workspace tests can run before certification
generates the reference frame. After certification, run
`cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test oracle_window -- --nocapture`
from the repository root. Look for `software window and portrait matched
oracle frame 7797 exactly` to confirm that the comparison ran.

`software_frame.rs` runs on the MIT sandbox pack, so hosted CI runs it. It
checks the following:

- Drawing twice changes neither the frame nor the session.
- A skipped draw loses nothing.
- A perturbed pixel, or one more revealed glyph, is located.
- A pixel or mode the slice does not draw is refused.

On the field, `Renderer::render` leaves pixels outside the dialogue
uncovered. It refuses battles, field menus, the world map and panel
scenes. The field map and sprites have separate layer checks
([below](#the-map-layer)). For the composed game surface,
[`render_field`](#the-observed-field) also needs presentation history.

The choice window has no oracle pair. Its menu font draws an opaque colour
0, which the slice refuses on a lit window line.

## The observed field

`Renderer::render_field` takes the [observed field](#animation-at-session-ticks)
and the same pack used to load the renderer. It draws the map, sprites,
priority tiles, [field covers](../field/TRANSITIONS_DECODED.md#implementation)
and dialogue in order. With the display off and live CRAM, the backdrop
hides those planes. The red poison flash lasts one presentation tick.

Check `Frame::covered` before comparing. Solid covers can hide a gap in
the field. A partial black cover carries gaps through and rounds each RGB
channel once to the nearest byte. The renderer refuses active scenes, retained
scene windows, battle entry and other modes with their own planes. Poison
and dialogue together are ambiguous because their client nodes share a
z-index. A refusal preserves the option to check an exposed layer separately.

The sandbox tests check all eight reveal steps, the teleport fade and
reload, poison, repeated and skipped draws, and the window over black.
For a client comparison, boot `packs/sandbox` with neutral input, the
default verification camera and a 60 Hz fixed step. Capture before input
at ticks 2–16 and 29–40. The 320×224 centre at both 960×672 and 1280×800
matched all 27 draws after one fewer session step. Advancing one extra
step changed all seven partially open frames. This checks the client and
software against each other. Tape 01 supplies only the timing of the handoff.

On a separate fresh sandbox boot at 1280×800, hold Up for steps 20–59
inclusive. Step 59 reaches the town door. For captures 19–152, compare
against the previous completed step. The full 320×224 was covered in
town and under solid black. The hall picture occupies only the top-left
192×160, so compare that rectangle while any of it shows. All 134 samples
matched with zero tolerance, including 24 partial fade samples that failed
with fixed-function blending. The walk test also checks that a partial
fade does not grant coverage outside the hall.

## The generic scene window

The scene window and the field menus share the frame tiles and the ordered
blits in `psiv_frame::window`. The client uploads one transparent plane
for the scene window, after its pictures and before the red flash.
`SceneWindow` places the frame at the pack's text-window origin. The
portrait has a separate rectangle in screen cells. A short replacement
sheet tiles across that rectangle, with incomplete copies cropped at
its edges. Destroying the window clears the rectangle and keeps the art.

[Girls sneaking out](27_GirlsSneakingOut.md) uses this path. A local
comparison used an isolated slot at the Aiedo counter and started event
`$23` at tick 30. All 71 sampled 1280×800 client captures were identical
across the change. Suppressing both draws left capture 156 unchanged.
At 157 and the eleven later samples through 500, only the portrait
`(48,56)` 48×48 and the frame `(24,160)` 272×48 changed on the normalized
320×224 screen. This checks the client against its previous output.
There is no cartridge pair for this scene. The small-sheet tiling and
window lifetime tests use synthetic colours and the sandbox window roles.

## Battle entry

`BattleSetup` resolves either an encounter or a scene's boss formation
against the mounted records. `Loading` holds the background and each
body at the [prepared pose](../battle/BATTLE_GEOMETRY.md#the-intro-sweep).
It wraps the two vertical scrolls independently, tests the uploaded rows
at those source positions and applies the runtime palette to each visible
pixel. A transparent pixel in a later body leaves the previous one visible.
The client reads its existing sprites once and uploads the result through
one reusable texture. The software check prepares the same planes directly
from indexed pictures.

```sh
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --lib battle::loading::
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test oracle_loading -- --nocapture
```

With local inputs, the second command checks the encoded files and RGB
digests and compares every pixel at 320×224. Each tick shows the previous
completed update. The session starts the event or requests the encounter
at tick 30.

| Path | Client ticks | Oracle frames |
| --- | --- | --- |
| Scene $7D, tape 45 | 571, 573, 577, 584, 587 | 7857, 7859, 7863, 7870, 7873 |
| Encounter $8A, tape 07 | 74, 76 | 24822, 24824 |

All seven comparisons have zero error. Only the two early palette levels
are pinned for the ordinary encounter. The story battle also exercises
the moving planes, their arrival and the hold before the opening roll.
Synthetic sheets check overlapping enemies, reserve slots, clipped bodies,
row limits and palette channels. The native stage checks exercise
the camera, scene bars, enabled enemies and handoff from the loader to
the first ordinary battle frame. On every sample, the probe checks the
position and size of the single display sprite. Enabled bodies can still
be partly or entirely behind the row mask. With a live renderer the probe
also reads back the texture and compares all 320×224 pixels against the
prepared surface. Set `PSIV_LOAD_REQUIRE_UPLOADS=1` to require all 21
readbacks. A headless geometry run records zero in `checked_uploads`.

## The battle plane

`psiv_frame::battle::Layout` takes the sheet dimensions once. Each
`draw` reads a `BattleView`, the mounted state and the formation’s enemy
anchors. It returns the source art and source and destination rectangles
for each draw in order. The first upload can cover only part of a cell.
The mounted panel goes below the windows, the HP readout or status panes
go over them, damage comes next and the priority cursor draws last.
See the [decoded placements](../battle/BATTLE_COMMAND_UI.md#the-layout-authority)
and the [mounted damage exception](../source-notes/README.md#other-recorded-deviations).

`BattleChrome` prepares the sheets and draws the list into one transparent
320×224 RGBA surface. It starts from a clear plane on each draw. Missing
art or an invalid source rectangle clears the whole plane and identifies
the failed draw. Only opaque plane pixels can count toward a comparison
of the windows alone.

`PartyPlane` selects a pose and the last target pivot for each visible
fighter, then mirrors the two Fusion pieces around their anchors. A vehicle
panel replaces the on-foot bodies. Both the client and the software tests
present the whole battle through one reusable owned `battle::stage::Stage`,
including pack art preparation, mounted window palettes, entry-sweep handoff
and invalidation. Godot retains image decoding and uploads one reusable
texture for the entry sweep and the battle, including the windows and cursor.
Resetting a stage drops its encounter poses, attack sheets, overlay clocks
and loader snapshot while keeping the prepared pack resources.

`BattleArt` reads the mounted picture tables and assembles the slot's
CRAM line. `EnemyBody` holds a separate timer for each piece. A tick
that advances art applies the descriptor rectangles in order, copying
transparent pixels too. A frozen piece keeps its timer while the
other pieces advance. Sampling the attack at the runtime's absolute age
selects its [two priority pictures](../battle/BATTLE_ANIMATIONS.md)
and one shared position, or a tint for a deferred attack. The bridge
decodes mod formats and uploads the pixels. It reports unrecognised
colours and leaves them as supplied. The software comparison rejects
such a sheet. If a replacement rectangle leaves its source or body, the
client reports the error and keeps the base pose. A missing background
leaves black behind the actors, and a wrong-sized one draws at the origin
after a diagnostic. The software comparisons require complete art with
the expected geometry.

```sh
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --lib battle::
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test battle
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test software_battle
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test oracle_battle
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test oracle_stage
```

The first command includes comparisons with the local decoded layouts when
present. The second uses synthetic runtime views to test first-upload
scanlines, separator holes, name selection, command and cursor tile order,
the six-tick cursor delay between poses, damage anchors and panel layering.

The third checks the pack's command words against the saved VDP state.
It also renders the command-idle fixture and verifies both the PNG and
full RGB24 hashes of tape 07 frame 25000. The name rectangle at (16,8)
is 96×24, the command rectangle at (24,40) is 64×56 and the status
rectangle at (16,168) is 288×48. Each is fully covered and matches at
zero error. The isolated window plane leaves the stage uncovered. Lowering a party
member's HP breaks the status comparison. Replaying the original draws
restores the original bytes.

A separate comparison draws the two enemy bodies against the selected
background. The 48×48 squares start at (88,72) and (184,72), outside the
windows and above the party row. Both match frame 25000 after 170
overlay updates from the fixture phase. Omitting either body, using
its entry phase or changing any one of its three pieces breaks the
comparison.

### Whole battle screens

`battle::stage::Stage` loads the pack's battle art, command tiles and both
on-foot and mounted window palettes once, then reuses them across encounters.
`observe_session`, `observe_battle_frame`, `observe_load`, `driver` and
`advance_fixture` drive the whole lifecycle from a live `Session` (or runtime
snapshot): entry sweeps, abandoned loads, load-to-battle handoff, direct starts
without a load, abort signals when a start cannot be presented, normal battle
close and holding the final defeated page beneath the game-over fade until the
title returns. `enter_load` and `start_or_handoff` retain the loaded formation
and enemy phases across the handoff from the entry sweep. If the formation or
event changes during loading, the presenter discards the old setup before trying
the replacement. Each `observe` clears any
loader state and prior view before consuming the runtime view and loop
signal; it advances the old pieces before applying a replacement, a new
freeze and the attack age. A draw can repeat or be skipped without advancing
any clock. It combines the background, bodies, low attack objects, party and
Fusion, high objects, then windows. A rejected view or reset clears a reused
surface and cannot leave the preceding frame drawable. `software_battle.rs`
exercises this session-driven lifecycle against the committed MIT sandbox pack.

`Renderer::render_battle` composes an observed battle, entry load or defeat
game-over hold into a 320×224 `Frame` from an observation-bound
`ObservedBattle` (returned by `Stage::observe_battle`, borrowing `Session` and
`Stage` together) and `FieldDisplay` without mutating the session or stepping
any clock. Bare `Renderer::render` still refuses battles, entry covers and game
over. `render_battle` enforces continuous session-to-stage observation identity
(matching `BattleIdentity`, live `BattleMode` view, loading snapshot,
map/background/vehicle setup, battle-defeat sequence and visible enemy bodies
during both loading and active battle), allows event-battle loading and battle
planes launched from panel cutscenes (`RunEventBattle` / `GameMode_LoadBattle`
replaces VRAM/CRAM), refuses non-battle modes, pre-load entry bands/screens,
field panel cutscenes and field poison flashes, ignores lower field-plane
covers behind the opaque battle plane, and applies scene-plane covers
(including the 14-frame defeat `SceneFadeOut` until title restore) and
game-over `display_off_colour` in client layer order.

The third command also compares all 71,680 pixels of that idle screen.
Omitting any party member breaks the comparison. The fourth checks the
following 18 complete 320×224 screens with local reference captures.
Each check pins both file and decoded RGB24 hashes, requires coverage
and compares a repeated draw. Ticks follow the client's pre-input capture
convention.

| Fixture | Oracle frame numbers |
| --- | --- |
| Two status lineups | 25000 in each run |
| Command strip and technique list | 25134, 25400 |
| Attack mapping change and strike | 25370, 25371, 25378 |
| Replacement after Fusion | 25560 |
| Preemptive opening | 24842, 24849, 24850, 24886, 24887, 24894, 24897, 24900 |
| Scene handoff, name and options | 7876, 7891 |

All match at zero error. These are selected moments. Mirroring the moving
Fusion pieces, the exact overlap order with attack objects and the flash
tint also have synthetic tests. The client checks remain separate.

## Camp and field menus

`psiv_frame::camp::CampMenu` takes the runtime's current menu view and
the mounted window, font and portrait art. It lays out the active pages,
keeps the cursor over its window and drops the portrait as teardown
begins. A draw neither handles input nor advances teardown. The same chrome draws the
[shop and inn windows](../camp/SHOP_LAYOUT_DECODED.md#reproducing-the-software-comparison)
from the session's shop view and the mounted keeper portrait.

The session supplies the selection, blink and opening widths for each
field menu. `CampChrome` draws the destination prompt, list and arrival
label, the guild board and the planet name. `DestinationPicture` binds
the covered planets to the current palette and takes both live CRAM
lines during a fade. `overview::world_map` repeats the mounted picture
and the blinking marker on the axes the view wraps. Its black backing
and marker colours carry over from the client. The software tests check
placement and layering with invented pictures and menus. They do not
establish a cartridge match for the map or the flight.

The software surface is the same one used by the battle windows. Each
field menu layer clears and rasterizes its ordered list on redraw.
Godot decodes the mounted images, uploads a texture per layer and applies
the live palette material for that layer. The guild board can therefore
keep its glyphs on a different CRAM line from its fill and separators.
A bad source rectangle clears the whole affected plane.

```sh
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --lib camp::
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test software_camp
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test software_places
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test oracle_field
```

The sandbox checks include cursor movement, word and glyph selection,
the flipped page arrow, the status portrait and a failed redraw.
With local inputs the field test also draws the
[three root windows](../camp/CAMP_MENU_LAYOUT.md#windows) at the same
state as the field check below. They cover 15,744 pixels of the pinned
frame 7675. The comparison checks the unmodified plane before Godot's
material. It requires zero error, rejects a moved item cursor and finds
an altered pixel in the money window. It does not certify the uncovered
field, arbitrary palette changes or later menu pages.

## The map layer

`psiv_frame::map` draws a `Layer` at the runtime camera. `MapPlan` uses
the variant selected by `Runtime::map_png` and `map_png_over`. Each
picture names its own art cycle. A plane without a cycle stays on its
original picture when the other changes. The client preloads the cycle
textures and software reads only the active frame.

Layout writes replace tiles in order on the base and priority pictures.
A transparent patch clears old priority ink. The
[conveyor programs](../field/MAP_UPDATES.md) retain their most recent
blits between updates. They draw over the patched base, below sprites,
so their transparent pixels leave the floor visible. Both renderers
use `TileAtlas` to translate tile IDs and chunk positions into pixels.

Picture pixel `(camera.x + x, camera.y + y)` appears at screen `(x, y)`.
With live CRAM, index `i` selects word `i` from lines 0 and 1. A supplied
index image encodes the slot in its decoded red channel. Without one, the
picture's PNG palette entry number supplies the slot. With inactive CRAM,
the picture and each patch keep their own colours. Godot and software
share image selection (`map_image_source`) and the 32-colour palette
(`map_palette`).

Only the pixels the map draws count as covered. Pixels past a picture's
edge stay uncovered. `map_layer` refuses screens that replace the field,
running scenes, a blanked display, line scroll, planes scrolled apart,
wrapping maps and unresolved updates or effects. It reports an art error
for missing active frames, unusable tile references, baked patches that
need more than 256 colours in one picture or opaque live slots above 31.

`rust/psiv-frame/tests/oracle_map.rs` plays the `camp-root` fixture headless
(the camp opens before frame 30; no input) to certify's tick 60. It pins
`main_frame_count` 59, map `$13` and camera `($258,$E8)` on both planes, then
compares the band `(0,136)` 320x48 of frame 7675 at `rmse=0`. The band is
read from the oracle's hash-pinned VDP state at that frame
(`oracle/states/camp_root_idle_vdp_7675.json`) before the comparison: the
display uses noninterlaced H40, the window plane and shadow/highlight are
off, both planes scroll whole with
the camera, every plane cell under the band is on CRAM line 0 or 1 (the
camp's windows draw line 2), and no sprite reaches it. The same check refuses
the rows just outside the band (the root menu window ends at y 135, the
meseta window starts at y 184), every sprite the oracle draws, the camera one
pixel off, and the window plane switched on. Moving the camera 1, 8, 16
or 32 pixels along either axis breaks the match. The test flips the low
red bit of each palette slot in turn and requires exactly eight slots to
change the band. It also locates a single perturbed pixel. Its
`--nocapture` output says `map layer matched oracle frame 7675 exactly`.

Hosted CI runs `software_map.rs` on the sandbox.

- The unlit town is its picture's own colours at the camera.
- A copy lit with a 64-word shadow draws the picture's indices, or those of
  an index image its record redirects to, through the runtime's CRAM.
- A second layout changes the base picture while its independent priority
  overlay stays still. Two writes compete for one tile. A belt on that tile
  retains its phase on odd ticks. The tests check pixels in both phases
  and refuse missing frames, missing tiles and out-of-range copies.
- Drawing leaves the session unchanged. The camp keeps the map underneath
  its windows. The title replaces the field.
- A perturbed pixel is located.

The oracle band holds no priority-overlay pixel and its map has no index
image, so the overlay and the redirect are checked on synthetic pictures and
the sandbox only. There is no cartridge comparison here for animated
tiles, layout variants, the picture edge or wrapping overworlds.

## The field layer

`psiv_frame::field` draws the field's sprites between the map's base picture
and its priority overlay, as a `Layer`: the shell's order (`field_map.rs`
puts the map at z 0, the sprites at z 5 and the overlay at z 20), with every
field sprite under the overlay because the pack's sheets carry no sprite
priority bit. `psiv_frame::sprites` holds the placement rules the bridge
also uses: which party member and map object draws (`map_objects`,
`member_sheet`), its idle sequence and frame, and its anchor
(`npc_pixel_position`, the standing cell's foot plus the sub-cell offset, or
`motion_pixel_position` for an object a routine moves). A frame's top-left
is the anchor minus the sheet's origin (`frame_top_left`), which the
bridge's `node_position` places its nodes from. A sprite's pixels draw
through its sheet's CRAM line while the CRAM is live, colour 0 transparent,
and its strip's own colours while it is not.

### Animation at session ticks

[`FieldAnimation`](../../rust/psiv-frame/src/animation.rs) owns the presentation
tick, sequence starts and NPC turns. For a software replay, initialize
`FieldAnimation` and `SceneVisuals` with `Default`, then call
`animation.enter_field(&session)` at boot (tick zero). For each unpaused
step, including each turbo step, advance in this order.

```rust
animation.begin_tick(&mut scene, Some(session.activity()));
let frame = session.frame(pad);
if let Some(field) = animation.observe(&session, &frame) {
    let sprites = field.field_sprites()?;
    let layer = field.field_layer(&pack)?;
    let pixels = renderer.render_field(&field, &pack)?;
}
```

All three reads are optional and repeatable. Keep observing every frame even
when skipping a draw. A shell pause runs neither clock. The presentation
tick advances through title, battle and menus, independently of
`main_frame_count`. The pre-input activity gates temporary actor movement
and elapsed playback through `Activity::runs_field_objects`. A sessionless
debug fixture passes `None` and advances those actors every tick. Native
pre-input capture at tick `t` sees the last completed draw, after `t - 1`
session frames in a one-frame-per-tick replay.

Godot interleaves the same model's `event`, `routed` and `sample` calls with
its other presentation effects. A step in progress walks while the field
has input. A held direction on `StepCompleted` keeps the stride across a
landing. Followers share that decision with independent facings and sequence
starts. A scripted actor displaces its slot. A sequence change or a frozen
party slot rewinds the sequence. A scripted NPC keeps its last assigned
anchor until the next node rebuild, including after a zero-return scene.
A fault can leave party members hidden. Observed draws refuse the field
until a scene reset or fresh entry clears that history.

Map node rebuilds restore NPC record idles while retaining the presentation
clock and party phases. Only a successful direct talk records a turn.
Opening a shop across a counter updates the facing in the runtime and
leaves that earlier turn on the node. Chests follow their live facing. Ordinary NPC
sequences use the absolute tick, with routine motion or a scripted pose
taking precedence. Beams and explicit scene mappings use their own indices.

The snapshot-only functions `field_sprites` and `field_layer` remain useful
on a field whose sprites have no retained scene state. Use `AnimatedField`
across scenes. A snapshot alone cannot recover a scripted anchor or
visibility retained on a fault. Snapshot draws withhold time-dependent
sequences, the party outside camp, routine-driven objects, and idle frames
where the record, live facing or last talk disagree. A withheld sprite has
`frame: None` and leaves its rectangle uncovered below the overlay.
`AnimatedField` resolves those frames from observed history, except for
routine-driven objects under camp. The native debug receipt's special
frame stays confined to Godot.

Where two sprites’ opaque pixels meet, those pixels are uncovered because
the layer lacks sprite ordering. Sprite pixels past the base picture's
edge stay uncovered too. `field_layer` refuses everything `map_layer` refuses, a scene (the shell
places its actors), a vehicle, a beam or eclipse-torch actor, an object a
scene rewrote, and a sheet, frame, line or colour index the pack does not
hold. The Godot client keeps a [scene visual state](../../rust/psiv-frame/src/scene.rs)
alongside its music cues. A scene reset clears character hides,
the VRAM blank and the dialogue selection. Persistent objects and loaded art
survive until field reload. Neither software path draws this temporary cast.
After a field object creation or spawn the layer refuses the field until a
map change clears that cast.
This includes objects that may already have despawned.

`rust/psiv-frame/tests/oracle_field.rs` replays the same `camp-root` session
as the map check (`rust/psiv-frame/tests/support/camp_root.rs`). Every field sprite on
screen must stand at the rectangle of exactly one entry of the oracle's
sprite table at frame 7675: the leader at `(152,86)` and object 7 at
`(-8,6)` are drawn; object 0, the wanderer at `(136,-8)`, is withheld. Before
any pixel is compared, the hash-pinned VDP state must show that only the
field's planes and that entry reach each rectangle, and that the entry is
below the priority tiles and on the CRAM line the native sheet names. The
on-screen parts of both drawn rectangles then match at `rmse=0`: all of the
leader's 16x32 and the 8x32 of object 7 inside the screen's left edge. The withheld rectangle stays
uncovered (no priority-overlay pixel falls in it), so the layer does not
cover the screen. The band still matches the map check. The leader's rectangle also checks the layering: drawn there,
the leader covers base pixels and sits under priority tiles the oracle
shows. The check fails on each of these:

- the leader omitted, or drawn above the overlay;
- the leader one pixel off along either axis;
- each other strip frame that draws differently;
- a low red bit flipped in each colour of its line that it draws;
- one perturbed pixel, which it locates.

Its `--nocapture` output says `field layer matched oracle frame 7675
exactly`.

`software_field.rs` runs on the sandbox, so hosted CI runs it:

- Snapshot-only placement draws the resting object and withholds the party
  until the camp owns the input.
- Observed ticks draw the walk through a held landing, release and turn.
  Skipping and repeating draws preserve playback. Omitting the landing
  event changes the next step's frame and pixels.
- A talk turn survives dialogue until a map refresh. A doorway replaces the
  NPC cast without restarting the presentation clock.
- A guide a talk turned to another idle frame is withheld, and drawn again
  once a talk turns it back; the other guide stays drawn.
- In a lit copy whose sheets name their CRAM lines, a sprite draws its line
  between the base and a priority overlay; a sheet that names no line is
  refused on a live palette.
- Drawing changes neither the layer nor the session, and the title is
  refused.

Synthetic tests cover independent follower phases, freezing and scripted
overrides, activity gates, direct mappings, temporary sequence selection
and compositing overlapping sprites. The sandbox exercises an unlit palette and a chest without a sprite.
Follower placement and visible chests still lack a session comparison.
`Renderer::render` still refuses the camp, so the field layer is not yet
part of a whole frame.
