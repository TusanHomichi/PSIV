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
`psiv_frame::stage_plane::StagePlane` uses the same `TitleSample::paint_surface`
software fade into its 320×224 RGBA8 `StagePlane` (`z = 550`) and reports
`TitleSample::backdrop_rgb()` for `RenderingServer.default_clear_color` so
wide-viewport margins match the Sega logo blue ramp without per-device GPU
modulate drift. The slot detail card and mod picker belong to the optional
shell UI. Replacement images use the same screen clip as the retail plane. A
malformed mounted replay picture fails to decode. An absent sample holds the
preceding picture.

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
rectangles. The Bevy host decodes custom images. `WindowPlane` blends the
dialogue art in straight alpha, recolours it on the CPU and combines it
with the other visible windows for a single texture upload. A held page
redraws when its live palette changes. A missing portrait leaves its
rectangle clear. An invalid source rectangle refuses the draw. If blending
translucent art produces a palette colour, the plane recolours that result.

Only the portraits requested by the current pack occupy the growing
Rust cache. The native memory probe counts those sheets against the
pack limit and tracks the one reusable host texture separately.

`rust/psiv-frame/tests/oracle_window.rs` plays the `retained-window-page`
fixture headless: the event starts before session frame 30, `RetailPace`
dismisses pages as `PSIV_DEBUG_RETAIL_PACE` does, and the session stops where
certify's tick 511 shows it: its `main_frame_count` is pinned to the native
state dump's at that tick. It then compares two regions of frame 7797,
through `psiv-compare`'s `region_rmse` and `first_mismatch`: the window
`(24,160)` 272x48 and the portrait `(40,104)` 48x48. At that hold the
mounted RGBA pixels before recolouring also match both regions exactly.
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
[`render_field`](#the-observed-field) also needs presentation history (and
leaves any unprovable sprite tie order or missing animation history uncovered).

The choice window has no oracle pair. Its menu font draws an opaque colour
0, which the slice refuses on a lit window line.

## The observed field

`Renderer::render_field` takes the [observed field](#animation-at-session-ticks)
and the same pack used to load the renderer. It draws the map, sprites,
priority tiles, [field covers](../field/TRANSITIONS_DECODED.md#implementation),
dialogue, shops, inns, the Hunter's Guild board, landing names and camp.
The opaque ship destination map (prompt, list and fading CRAM backdrop) and
the overworld map (blinking marker and planet label) share window z-index 1000.
[The presenter](../../rust/psiv-frame/src/display/overlays.rs) places a one-tick
poison flash at 1001 and the disabled-display backdrop at 1002 on all hosts.
Blanking resumes on the first defeat-hold frame after the closing battle tick.
Pre-load `CoverPlane::AboveWindows` bands and uniform screens at 1100 cover
even portraits and the disabled display. All field menu overlays
reuse `CampChrome`, `CampMenu`, `DestinationPicture` / `DestinationState`,
`job_board_visible`, `overview::world_map`, window-plane rasterization and
`WindowLine` palette rules (including CRAM lines 1 and 3 for the guild board's
collected and closed rows, unlit and live).

Check `Frame::covered` before comparing. Solid covers, opaque full-screen
displays, `AboveWindows` bands/screens and opaque menu windows resolve the
pixels they hide. A partial black cover, a partial `AboveWindows` band over
unmodeled scene/cutscene planes or off-map areas, or a transparent window gap
carries coverage gaps through, and a partial black cover rounds each RGB channel
once to the nearest byte. The renderer refuses unobserved, expired, mismatched
or stale `AboveWindows` covers, loaded battle frames (which go through
`Renderer::render_battle`), unobserved or dirty scenes without an `AboveWindows`
cover, retained scene windows without an `AboveWindows` cover, faulted scenes,
in-flight planet/caption cutscenes and other modes with their own planes.
The renderer refuses windows during a poison flash, multiple modal screens,
or dialogue alongside camp, shop, destination or world map. When both dialogue and the guild board appear, the plane
draws the board over the dialogue. `Renderer::render` and
bare snapshot `map_layer`/`field_layer` still refuse battle entry covers, shop,
guild board, destination, world map, flight and active scenes (`Renderer::render`
also refuses camp). A refusal preserves the option to check an exposed layer
separately. `software_above_windows` exercises the sandbox band, portrait,
screen, `display_off`, small-map, panel-cutscene and missing-history contracts,
and `oracle_above_windows` checks all seven `AboveWindows` pairs against pinned
local oracle captures when present.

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

## Scene panels, pictures and opening stage

`psiv_frame::scene::planes` composes the three scene-picture planes onto
reusable 320×224 RGBA surfaces shared with the Bevy host's single plane upload:

- `ScenePanels` composes the `PanelStack` in visible DMA order, tiling and
  clipping each panel into `(0, 0, 320, 224)` with straight-alpha compositing.
- `ScenePictureLayer` places the visible `PicturePlane` entry at its manifest
  `(screen_x, screen_y)` offset without tiling, clipped to 320×224.
- `OpeningPlane` fills the 320×224 stage with live CRAM word 0 (or black while
  no palette is live) and tiles the opening background into
  `(0, screen_y, 320, 128)`.

Each plane registers compact metadata only (panel IDs, pack paths, palette
layouts, picture offsets and opening band path — no eager pixel buffers at
startup or while inactive) and loads pixels lazily through `SceneArtSource`
(`PackOverlay` in engine-free code, with the host's engine-format fallback for
non-PNG or non-8-bit/interlaced mod images). Each visible image retains at most
one pixel representation at a time: a live `IndexedSheet` when CRAM is live and
the source is an 8-bit indexed PNG (`IndexLayout::Panel` for panels,
`IndexLayout::Plane` for scene pictures and the opening background, preserving
full 8-bit `tRNS` index alpha), or a baked straight-alpha `Sheet` when CRAM is
unlit or a mod supplies a valid non-indexed image. Repeated draws skip I/O,
decoding, recolouring and plane repaints when visible state and tracked CRAM
lines are unchanged; transitioning panels (`dma`), replacing or clearing
pictures, ending the opening (`end`), `destroy_all`, `invalidate` and
reconfiguration immediately drop resident art and surfaces no longer needed by
the visible stack while retaining still-visible panel IDs without reloading.
These are individual scene planes, not whole-frame coverage: `Renderer::render`
and `Renderer::render_field` still refuse active/panel scenes, and unrelated
overlays, credits, field maps and unsupported scene effects remain separate.

Run `cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test scene_planes`
for the synthetic and sandbox checks (stack ordering, DMA boundaries, offsets
and tiled clipping, live vs baked palette selection, error atomicity, bounded
residency across many scenes, zero steady-state I/O/decoding and surface reuse).

## Text plane

`psiv_frame::text_plane::TextPlaneRenderer` rasterizes `TextPlane` (`RunText2`
opening crawl and ending staff cells, row-major) followed by flight captions
(`GetPlaneAOffset d3=4,d4=$17`, drawn last) onto a reusable transparent
320×224 `Surface` composed onto the shared `StagePlane` (`z = 550`,
`psiv_frame::stage_plane::StagePlane`):

- `Ink::Crawl` modulates baked `dialogue/font.png` pixels by the opening crawl
  colour (`$073E86`/`$073EA4`).
- `Ink::Line(0..=3)` recolours indexed `dialogue/font.png` pixels through live
  CRAM (`IndexLayout::Line(line)`) and draws nothing when CRAM is unlit or the
  font has no palette indices.
- `Ink::Caption` modulates baked `$0EEE` glyphs to live `TEXT_COLOUR_SLOT`
  (`$005E / 2`) when CRAM is live, falling back to the crawl colour when unlit.

Font pixels load lazily through `TextFontSource` only while visible and drop
immediately on hide (`reconcile` / `clear_residency`), `invalidate` or
reconfiguration; steady-state redraws and unrelated CRAM-line changes skip
repaints and uploads. Run
`cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test text_plane`
for the synthetic and sandbox checks, and
`cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test oracle_opening`
for the `opening-p1`/`opening-p2` oracle checks (skips without local inputs).

## The generic scene window

The scene window and the field menus share the frame tiles and the ordered
blits in `psiv_frame::window`. `StagePlane` composites the scene window
onto the `z = 550` stage surface, after scene panels and before the red
flash. `SceneWindow` places the frame at the pack's text-window origin. The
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

All seven comparisons have zero error. The encounter pins two early
palette levels. The story battle also covers moving planes, arrival and
the hold before the opening roll. Synthetic sheets cover overlapping enemies,
reserve slots, clipping, row limits and palette channels.

Through the first ordinary battle frame, each native sample checks the
camera, bar edges in world coordinates, enabled enemies and the single
sprite’s position and size. The row mask can hide all or part of a body.
Set `PSIV_LOAD_REQUIRE_UPLOADS=1` to require all 21 live readbacks against
the prepared 320×224 surface. Headless runs record zero in `checked_uploads`.

`PresentationState::viewport_plan` retains 320×224 until `SceneEnded` after
a scripted battle. Regular encounters let the field expand immediately.
The Bevy host renders letterbox/pillarbox bars outside the active viewport
on zoom and resize.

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
and invalidation. The Bevy host retains image decoding and uploads one reusable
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

The field menus and battle windows share the same software surface type.
On redraw, `WindowPlane` rasterizes each layer's ordered list, recolours
it through that layer's CRAM line and composites it onto one 320×224
surface. This keeps the guild board's glyphs on separate lines from its
fill and separators. A bad source rectangle discards the affected layer.
The Bevy host uploads the result to one reusable nearest-filtered texture.

```sh
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --lib camp::
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test software_camp
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test software_places
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test window_plane
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test oracle_field
```

The sandbox checks include cursor movement, word and glyph selection,
the flipped page arrow, the status portrait and a failed redraw.
With local inputs the field test also draws the
[three root windows](../camp/CAMP_MENU_LAYOUT.md#windows) at the same
state as the field check below. They cover 15,744 pixels of the pinned
frame 7675. The comparison checks the plane before live recolouring.
It requires zero error, rejects a moved item cursor and finds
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

On clamped maps (`CameraEdges::Clamped`), picture pixel `(camera.x + x,
camera.y + y)` appears at screen `(x, y)` clipped to the picture's bounds, and
pixels past the edge stay uncovered. On wrapping maps (`CameraEdges::Wrapping`,
the toroidal overworlds selected by `Field_Map_Index & $FFFE == 0`,
`loc_45640`/`loc_45686` in [the field camera](../field/CAMERA.md#commit-clamp-and-wrap),
4096×4096 pixels in [extraction](../EXTRACTION.md)), coordinates wrap
horizontally and vertically modulo the picture's dimensions
(`((camera.x + x).rem_euclid(width), (camera.y + y).rem_euclid(height))`).
`map_views` decomposes either mode into contiguous non-overlapping source and
screen slices: at most one clipped slice on clamped maps, one interior slice or
two edge / four corner slices on wrapping maps, and repeating slices when a
wrapping picture is smaller than 320×224. Decoded `MapPicture`s keep full map
dimensions (never pre-cropped to 320x224) as either live CRAM indices
(`IndexedMap`) or straight-alpha RGBA8 (`Sheet`). With live CRAM, a `PackIndex`
redirect always decodes as live indices on lines 0 and 1 from its decoded red
channel; without a redirect (`Rewrite`), an 8-bit indexed PNG decodes as live
indices while a non-indexed 8-bit PNG (greyscale, RGB, greyscale+alpha or RGBA,
honoring `tRNS` transparency keys) falls back to baked RGBA. With inactive CRAM
(`Baked`), every 8-bit PNG decodes to baked RGBA. Base, priority overlay and
conveyor-belt planes decide indexed vs baked independently; art-cycle frames
and layout patch atlases follow their plane's mode and refuse a baked fallback
on a live-indexed plane. The host and software share image selection
(`map_image_source`) and the 32-colour palette (`map_palette`).

Only fully opaque pixels (`alpha == 255`) count as covered in `Layer`.
Transparent pixels (`alpha == 0`) leave lower pixels alone; partial alpha
(`1..=254`) is refused on live-indexed pictures (VDP 1-bit opacity), preserved
verbatim in baked `Sheet` pixels and layout tile replacements, and left
uncovered in `Layer` draws (even over an opaque lower pixel, on both clamped
and wrapping maps). `map_layer` refuses screens
that replace the field, running scenes, a blanked display, line scroll, planes
scrolled apart, planes with differing edge rules or wrapping extents, empty
wrapping extents, and unresolved updates or effects. It reports an art error
for missing active frames, unusable tile references, mismatched plane/atlas or
plane/cycle colour modes, malformed PNG/tRNS inputs, partial alpha on
live-indexed pictures, opaque live slots above 31, or wrapping pictures whose
dimensions disagree with the camera's wrapping extent.

The Bevy host positions one nearest-filtered texture at the integer viewport origin.
The native viewport is 320×224. Widescreen with smooth camera motion uses
up to 416×241 pixels to cover both ends of a 16-pixel step. The map, belts,
art cycles and priority overlays use the same clamped or wrapping geometry
as the software layer.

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
- A toroidal sandbox map (`id: 0`, `CameraEdges::Wrapping`) draws interior,
  horizontal/vertical edge, corner, walked seam-crossing and smaller-than-screen
  repeating views, and refuses a wrapping picture whose size disagrees with the
  camera extent.
- A baked RGBA base picture on a lit map falls back to baked colours (including
  its patches and art-cycle frames) while untouched priority overlays and
  conveyor belts keep live CRAM; RGB `tRNS` overlays, baked RGBA belts and
  partial-alpha patches preserve RGBA in `Sheet` while leaving partial-alpha
  pixels uncovered in `Layer`, and baked patch atlases or cycle frames on a
  live-indexed plane are refused.
- Drawing leaves the session unchanged. The camp keeps the map underneath
  its windows. The title replaces the field.
- A perturbed pixel is located.

The oracle band holds no priority-overlay pixel and its map has no index
image, so the overlay, redirect and wrapping views are checked on synthetic
pictures and the sandbox only. There is no cartridge comparison here for
animated tiles, layout variants, the picture edge or wrapping overworlds
([camera status](../field/CAMERA.md#the-camera-columns-on-map-13),
[overworld hooks](../field/MAP_EFFECTS.md#12-native-overworld-page-hook-consumption)).

## The field layer

`psiv_frame::field` draws the field's sprites between the map's base picture
and its priority overlay, as a `Layer` or viewport-aware `FieldCanvas`: base
map, conveyor belts, `$124` moving platforms (z 4), field actors (z 5) and
priority overlay, with every field sprite under the overlay because the pack's
sheets carry no sprite priority bit. The Bevy host displays the field at z 5,
above scene plane-A pictures at z 1. `psiv_frame::sprites` holds the
placement and visibility rules: which party member, mounted vehicle or map
object draws (`map_objects`, `member_sheet`, `vehicle_sheet`, `field_vehicle`,
`FieldSpriteVisibility`), its idle sequence and frame, and its anchor
(`npc_pixel_position`, the standing cell's foot plus the sub-cell offset, or
`motion_pixel_position` for an object a routine moves). A frame's top-left is
the anchor minus the sheet's origin (`frame_top_left`); `screen_anchor` and
`screen_frame_top_left` apply the runtime `Camera::sprite_pos` rule
(`FieldObj_CalcSpritePos`, `ps4.asm:89801`, wrapping across seams via
`loc_4509C`, `ps4.asm:89860` in [the field camera](../field/CAMERA.md#commit-clamp-and-wrap))
with the `$80` sprite origin removed.

[`SpriteStrips`](../../rust/psiv-frame/src/field/strips.rs) and `FieldCanvas`
own field strip loading and colour-mode rules for both regular sheets and
packed temporary sheets:

- **Indexed strips on a live CRAM line (`0..4`)**: an 8-bit indexed PNG (colour
  type 3) draws through its sheet's CRAM line while CRAM is live (colour 0
  transparent), and draws its own PNG palette and `tRNS` alpha while CRAM is
  unlit. Unlike `psiv_frame::palette::IndexedPixels::recolor_into` (which passes
  partial `tRNS` alpha through and turns indices `> 15` transparent),
  `psiv-frame` conservatively refuses partial `tRNS` alpha (`1..=254`) and
  opaque indices `> 15` on live-indexed strips rather than falling back to
  baked colours or silently dropping pixels.
- **Baked non-indexed mod art**: an 8-bit greyscale, RGB, greyscale+alpha or
  RGBA PNG (colour types 0, 2, 4 or 6, honoring `tRNS` keys) decodes into
  straight-alpha RGBA8 (`Sheet`) and always draws its baked pixels regardless
  of live CRAM or `cram_line`. Fully opaque pixels (`alpha == 255`) cover;
  transparent pixels (`alpha == 0`) leave lower layers intact; partial-alpha
  pixels (`1..=254`) blend back-to-front in straight alpha into `FieldCanvas`'s
  RGBA8 plane while staying uncovered in `Layer` and `FieldCanvas::covered`
  until a provably-in-front opaque sprite or priority overlay covers them.
- **Unlined indexed strips (`cram_line` absent or `>= 4`)**: on an unlit
  palette they draw their baked PNG palette and `tRNS` alpha (preserving
  partial `tRNS` alpha). On a live palette, strict verification
  (`field_layer`, `compose`, `FieldCanvas::render_session`,
  `render_observed`, `render_observed_with_scene`) refuses them as
  `Unsupported::Art`, whereas `FieldCanvas::render_presentation` draws their
  baked PNG colours (matching `psiv-godot`'s `SpriteStrip`) and withholds
  strict coverage.
- **Cache invalidation**: `FieldCanvas`'s `StripCache` keys strips by resolved
  path, frame geometry, normalized `cram_line` and `wants_live` (`cram.live &&
  line.is_some()`), and its frame cache tracks per-line CRAM words only for
  lines read by drawn live-indexed sprites (mirroring `CramState::line_generation`),
  so CRAM mutations on unused lines or baked/unlined strips reuse cached frames
  while `cram.live` flips, overlay swaps and `invalidate()` reload cleanly.

The Bevy host calls `FieldCanvas::present_live` with immutable borrows of
`FieldAnimation` and `SceneVisuals` from the shared
[`PresentationState`](#shared-presentation-observer) for both simulation-step
uploads and wall-clock camera or viewport refreshes. Pose selection,
rewritten-NPC playback latching and dynamic temporary-node tie-order slots are
observed once per step before drawing (`sample_with_scene` / `observe_frame`),
so draws never mutate animation or order history. A stationary cache hit reuses
the uploaded texture.

Live draws take a session and history separately, so only their RGBA pixels
are available. To certify pixels, pass an `AnimatedField` to
`render_observed_with_scene` or `render_presentation`. The latter also draws
incomplete scenes and withholds coverage where layer state is uncertain.

### Shared presentation observer

[`psiv_frame::presenter::PresentationState`](../../rust/psiv-frame/src/presenter.rs)
owns the single per-tick observation boundary shared by the Bevy host (`bevy/`) and
portable engine-free Rust callers: `FieldAnimation` (with `FieldDisplay` and
`FieldSpriteOrder`), `SceneVisuals`, `PanelStack`, `PicturePlane`, opening
visibility, `SceneWindow`, `RedFlash`, `TextPlane`, flight caption, cinema
letterbox, `CramState` and `battle::stage::Stage`.

The [shared capture harness](../../rust/psiv-frame/src/harness.rs) resolves
launch selectors, boot precedence and shot schedules from host inputs.
For a shot at tick `T`, `HarnessStepper` checks the completed observation at
`T - 1` before advancing the clock or running any debug hook. Shots at the
same tick share one readback. State paths share one report of the observed
field or battle, including the field leader retained during a battle fixture.
Title shots omit the state report. A foreign session or a missed output
prevents the step from advancing either clock or consuming a one-shot hook.
If a debug battle cannot be presented, the stepper aborts it before choosing
the next driver. The Bevy host retains file I/O, audio and viewport presentation.

The [tape sequencer](../../rust/psiv-frame/src/harness/tape/sequencer.rs)
drives START or CONTINUE before offering the first gameplay pad. The stepper
counts consumed gameplay inputs and ordinary camp saves at the same observation
boundary. A paused or post-stop observation must preserve both clocks, and an
unobserved session cannot authorize another pad. The replay driver still
applies ordinary host input and records checkpoints, captures and measurements.

Each unpaused step calls `begin_tick` once — returning a linear, non-`Copy`
`TickToken` — and passes that token and the `Session::frame` output by value
into `observe_frame` (or `step` for headless callers), returning typed
`HostEffects` (`HostAudio`, `CameraTarget`, `BattleStep`, letterbox, title and
diagnostics). Both live hosts use `CameraTarget` from the last observed step.
Battle and title put the retail surface at the origin and discard any pending
fractional field scroll. Scene bars preserve the retail aperture until the
presenter releases them, even after the runtime leaves its scene. Shell pauses
and blocking title modals skip `begin_tick`, keeping every presentation clock
frozen. `observe_frame` owns the retail cross-plane
rules once: picture `DmaPlanes` blanking the field map, `DialogueSignal::Closed`
clearing panels only on `DialogueWindow::Standard`, dialogue red-flash
durations (`ZioEyesRed` = 6 ticks, `SabotageAlarmRedPalette` = 18 ticks),
single-sample field updates when a battle load closes inside field mode, and
pre-draw temporary-slot observation. All renders and probes borrow
`&PresentationState` immutably (`animated_field`, `observed_battle`,
`FieldCanvas::present_live`, `Stage::draw`, and `reconcile_visible` on lazy
`ScenePanels`/`ScenePictureLayer`/`OpeningPlane` caches), guaranteeing that
repeated or skipped draws never advance clocks or mutate observed state while
preserving strict `Frame::covered` and bounded scene-plane residency.

Run `cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test presenter`
for the zero-ROM sandbox and synthetic contract checks.

### Whole-frame composition

`Renderer::compose_frame` draws a 320×224 `Frame` from the last
`PresentationState` observation, a live `Session` and its `PackOverlay`.
Drawing borrows the observation and session immutably. Only `RenderCaches`
changes between draws. `RenderOptions` selects retail colours or
`ReduceFlashes` and can supply the existing camp capture pin.

The [compositor](../../rust/psiv-frame/src/software/compose.rs) documents
the draw order, including title and battle replacement, field and scene
covers, retained windows and the final display-off and battle entry planes.
A missing visible asset or conflicting plane returns `Unsupported`.
Translucent pixels retain any underlying gaps in `Frame::covered`.

At `z = 550`, the Bevy host uploads the shared
[`StagePlane`](../../rust/psiv-frame/src/stage_plane.rs) (title, battle or
the cutscene-and-text stack) alongside the lazy `z = 1` plane-A picture
plane. It shares the same scene, text, credits and scene-window caches with
`compose_frame`, drops title and scene residency when hidden or reloaded,
and is checked by `cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test stage_plane`.

At z = 1000, the Bevy host uploads the shared
[`WindowPlane`](../../rust/psiv-frame/src/window_plane.rs) for dialogue and
choices, shops, destinations and arrival labels, the world map, job board
and camp. The poison flash follows the windows. The strict software path
uses the same palette and raster helpers and reports gaps in the layers it
draws.
Hidden planes release their pixel buffers during reconciliation. Call
`RenderCaches::invalidate` on an in-place pack reload.

The runtime stamps each emitted frame with its session, revision and position
in the output sequence. The presenter checks continuity on observation and
freshness again before drawing. Skipping a draw is safe. Missing an output
can lose a plane transfer. A synthetic tick can extend only the current
observation. It cannot replace a missed output. Field entry and pack reload
can reset history at boot or on a settled field. They refuse a running
scene whose earlier plane transfers cannot be reconstructed.
A live battle stage belongs to
one session even when another encounter has identical counters and seeds,
and an externally aborted battle stage still reconciles before a menu takes
the next input.
Moving the session in memory or adjusting a setting that affects only future
ticks preserves the observation.

The capture hook for tape 36 runs its camp inputs within presentation tick
30. The session advances by four, eight or nine extra frames to reach the
town list, message or acknowledgement. The shell's neutral frame starts
teardown. As in the shipped client, a shot reads the preceding render.

Run the synthetic suite and the independent software comparison from the
repository root.

```sh
cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test software_compose
PSIV_REQUIRE_ORACLE=1 cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test oracle_compose -- --nocapture
```

The strict run requires the retail pack and all 62 certified comparisons.
It checks 51 full frames and 11 designated regions, including both regions
that use the same retained-window capture. All 62 check the PNG digest and
pixel equality. The 31 cases with an independent RGB24 receipt check that
digest too. Flipping one bit at each of three positions must identify the
exact changed pixel. Source-only runs without `PSIV_REQUIRE_ORACLE` report
missing inputs separately. The shipped client still runs its own certification.

After landing, the place name from `FieldRoutine_PlaceName`
(`ps4.asm:136552–136646`) appears over the reloaded field and the scene
cover at z = 1000. During flight (`loc_64C1E`, `ps4.asm:134644–134714`),
the compositor can return a frame when the display is off or an opaque
full-screen cover hides the planet and its caption. A scene cover still
leaves the upper windows visible, so conflicting windows prevent that
shortcut. An exposed planet returns `Unsupported::Mode("flight")`. The
pack lacks the [planet layers and scroll](41_InsideSpaceship.md#not-modelled)
from `loc_643B8`, `loc_644AE` and `Camera_X_Pos_FG`.

Run `cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test software_compose_flight`
to check the landing window, caption timing and cover boundaries using
the sandbox pack.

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

The Bevy host interleaves the same model's `event`, `routed` and `sample` calls with
its other presentation effects. A step in progress walks while the field
has input. A held direction on `StepCompleted` keeps the stride across a
landing. Followers share that decision with independent facings and sequence
starts. A scripted actor displaces its slot. A sequence change or a frozen
party slot rewinds the sequence. A scripted NPC keeps its last assigned
anchor until the next node rebuild, including after a zero-return scene.
A fault can leave party members hidden. Observed draws refuse the field
until a scene reset or fresh entry clears that history. A mounted vehicle
uses the current map's vehicle sheet and replaces the party without hiding
map NPCs. [Driving animation](../field/VEHICLES.md#driving-animation)
follows consecutive ticks of actual motion through turns and landings.
Reading a frame never advances that count.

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
`AnimatedField` resolves those frames from observed history, including
wanderers and the [Mouse routine](../field/NPC_WANDER.md#the-visibility-gate-measured)
whose runtime `FieldObj_Animate2` mapping (`ObjectMotion::mapping`, `$10/$11`,
`ps4.asm:88830-88855`, `95081-95107`,
`97257-97317`) stays frozen while camp, shop or suspended guild menus park
field-object updates (`Field_MenuLoop`, `ps4.asm:117143-117148`). Routine-driven
objects without tracked animation phase (such as unmodeled bespoke walkers or
externally repositioned/turned wanderers) and bare snapshots without observed
history still fail closed under suspended menus. Ordinary gameplay never
inherits a fixture pin; the `PSIV_DEBUG_CAMP=1` receipt fixture retains the
explicit fixture-only `DebugCampReceiptPin::tape_22()` opt-in because its
29-frame pixel-placed lead-in idles slot 0 before camp opens.

Overlapping known opaque field sprites resolve in `psiv-godot`'s
shipping `Field` tree order (`y_sort_enabled = true`, `$124` moving platforms
at `z_index = 4`, all other field sprites at `z_index = 5`): `z_index` tier
first, then feet-Y origin (`rect.y + rect.height`, matching
`SpriteStrip::node_position`) within a tier, then `Field` child order on equal
feet-Y (`FieldSpriteOrder`, tracked across NPC rebuilds, follower pool growth
and any observed `temporary_nodes` allocations/reuses). Facing selects frames
only and does not affect order. This models the retired Godot shell rather than
claiming cartridge VDP sprite-priority agreement. Without observed tree
history, only cross-tier (`$124` moving platform behind `z_index = 5` actors),
distinct feet-Y and history-invariant ties (`Follower` slots ascending behind
`Leader`; `Vehicle` behind map `Object`s in ascending slot order) resolve,
while equal-feet-Y party/NPC ties, same-tier equal-feet-Y ties involving
dynamically allocated `temporary_nodes` without recorded reuse history,
withheld rectangles, duplicate-object ties and (on clamped maps) pixels past
the base picture's edge stay uncovered below the priority overlay.
[`psiv_frame::field::actors`](../../rust/psiv-frame/src/field/actors.rs) holds
the draw decisions for bespoke barrier beams (`FieldObj_BarrierBeam1..4`),
`$338` Eclipse Torch flames and rewritten map NPCs, composited directly by
`FieldCanvas::render_presentation`. Rewritten map NPC playback start ticks
latch during shared simulation-step observation
(`FieldAnimation::enter_field_with_scene`, `reload_field_with_scene`,
`observe_with_scene` and `sample_with_scene` against a `TemporarySheetLookup`),
never during drawing or readback: latching honors hidden-screen policy (no
latching on title, battle, battle-entry loading or game-over screens),
temporary-object `Draw` slot precedence, `SetArtTile` overrides, packed sheet
availability and `LoadArt` prerequisites, binds each latched start to its live
`(object_id, art_tile)` pair, preserves starts across `SceneEnded` and
same-identity temporary shadowing, and clears them on `SetArtTile` change,
despawn, departure from rewritten playback, `FieldReload`, `MapChanged` or
title re-entry so `FieldCanvas::render_presentation` and strict observed
renders share identical playback age regardless of repeated or skipped draws.
[`psiv_frame::field::temporary`](../../rust/psiv-frame/src/field/temporary.rs)
holds the draw decisions for ordinary scene-created temporary field objects
(anchors, playback precedence, `$124` moving-platform z-layering, absence
reasons, visibility and history guards), composited directly by `FieldCanvas`.
Both `field_layer` and `AnimatedField::field_layer`
draw visible barrier beams directly from their runtime-owned mapping and omit
hidden beams. `AnimatedField::field_layer_with_scene` also draws observed
scene-created temporary objects (via `FieldAnimation::observe_with_scene` and
`SceneVisuals::observe_event`), rewritten map NPCs and Eclipse Torch flames
when supplied with observed
[scene visuals](../../rust/psiv-frame/src/scene.rs) and matching packed
temporary sheets (`presentation/panels.json`). Without those visuals and sheets,
all three remain refused. `field_layer`, `field_sprites` and
`field_layer_with_scene` refuse everything `map_layer` refuses on the camera,
active or faulted scenes (including boarding pans and
`Event_GettingOffVehicle`), retained character visibility hides, unobserved or
out-of-sync scene-created field-object history, missing temporary sheets
(including the former Godot map-NPC fallback), unloaded `LoadArt` prerequisites,
unanchored active temporary objects, missing authored playback sequences,
unmatched rewritten `(object_id, art_tile)` pairs, unobserved rewritten
playback start ticks, stale beam playback, sprites on a wrapping map smaller
than 320×224, a sprite whose period-shifted alias intersects the screen outside
`Camera::sprite_pos`'s `obj < camera / 2` seam test, and any sheet, mapping,
frame, CRAM line or colour index the pack cannot draw (including a mounted
vehicle whose sheet is absent). The session records the moving vehicle's
elapsed ticks, so the same mapping is available on snapshots and observed
draws. The Bevy host keeps
[scene visuals](../../rust/psiv-frame/src/scene.rs) alongside its music cues. A
scene reset clears character hides, non-persistent `ObjectAnimation` entries,
the VRAM blank and the dialogue selection. Persistent scene-created objects and
loaded art survive until `FieldReload` or map change. Expired temporary objects
(`frames_left == 0`) are omitted cleanly and leave any underlying map sprite
visible.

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
exactly`. `oracle_field.rs` also checks two composed observed-field camp proofs
through `Renderer::render_field`:

- **Setup receipt (`camp_fixture` / `PSIV_DEBUG_CAMP=1`):** without the
  explicit pin, the fixture's 29-tick lead-in leaves slot 0 on its idle frame
  0 (mismatching only inside slot 0's 384 visible pixels while matching the
  other 71,296 pixels at `rmse=0`); with `DebugCampReceiptPin::tape_22()`, all
  320×224 (71,680) pixels of frame 7675 match at `rmse=0`.
- **Ordinary playback (no pin):** starting from tape 22's pre-camp idle state
  (`f7605`, slot 0 idle at `(736,224)` with `animation: None`), ordinary field
  ticks step slot 0 (`f7606` idle → `f7607..f7610` Down step) and ordinary camp
  input holds it frozen through `f7675`, covering and matching all 320×224
  (71,680) pixels of frame 7675 at `rmse=0` with no debug pin, while early/late
  camp timing, cursor moves, or pixel perturbations break the match.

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
- In a lit copy whose sheets name their CRAM lines, an indexed sprite draws its
  line between the base and a priority overlay; an unlined indexed sheet is
  refused on a live palette in strict mode and draws baked without strict
  coverage in `FieldCanvas::render_presentation`. Baked RGBA regular and
  temporary strips draw their baked colours on lit maps with back-to-front
  partial-alpha blending and conservative coverage, and skip CRAM redraws on
  unused lines (`field_canvas` `strips` tests and `field::strips::tests`).
- Mounted vehicles in a sandbox copy with synthetic vehicle sheets select
  map-variant sheets, hide leader and follower occupants while keeping NPCs,
  render live CRAM line 3 under the priority overlay, advance multi-frame
  driving through landings and turns on snapshots and observed draws,
  and restore occupants and follower freeze after dismount.
- On a toroidal sandbox map (`id: 0`), sprites wrap across corner seams under
  the wrapped priority overlay, while wrapping maps smaller than 320×224 and
  sprites aliasing across the left-of-zero seam are refused.
- Drawing changes neither the layer nor the session, and the title is
  refused.

- Visible barrier beams draw their direct `walk_down` mapping between the base
  and priority overlay while hidden beams stay omitted; missing `walk_down`,
  missing sprites and unlined live sheets are refused.
- Rewritten map NPCs stay refused without scene visuals, unloaded `LoadArt`,
  unmatched `SetArtTile` overrides, unobserved play-once start ticks or stale
  routine/tile/tick history, latch deterministically during simulation-step
  observation across repeated/skipped draws, re-entry, hidden screens and
  faulted presentation (which withholds strict coverage while strict renders
  refuse), and draw their temporary sheet on its CRAM line while suppressing
  the replaced map sprite once full state is present.
- Observed scene-created temporary objects draw their packed temporary sheet on
  its CRAM line while suppressing any underlying map sprite, advance authored
  playback and walks, omit expired `ObjectAnimation` entries, place `$124`
  moving platforms strictly under `z_index = 5` actors while keeping unproved
  same-tier ties uncovered, wrap across seams with alias guards, and refuse
  active or faulted scenes, retained character hides, missing sheets or
  fallbacks, unloaded `LoadArt`, unanchored spawns, missing playback sequences,
  out-of-sync scene visuals and unlined live sheets.

Synthetic tests cover independent follower phases, freezing and scripted
overrides, activity gates, direct beam and Eclipse Torch mappings at literal
pixel coordinates, rewritten-NPC art-tile and playback-history rules, temporary
anchor/playback/layer/absence/lifetime decisions, mounted visibility and field
sprite overlap ordering (`$124` plank z-tiers, feet-Y origins, history-invariant,
tree-lifecycle and reused `temporary_nodes` ties, vehicle/NPC overlap,
transparency, priority overlay and withheld/ambiguous preservation). The sandbox
exercises an unlit palette and a chest without a sprite. Follower placement,
mounted frames, sprite overlap ordering, wrapping overworlds, visible chests,
barrier beams, rewritten NPCs, Eclipse Torch flames and scene-created temporary
objects still lack an oracle comparison here. `Renderer::render` still refuses
camp, shop, guild board, destination, world map and flight on a bare session;
`Renderer::render_field` composes camp, shop/inn, clean observed guild board,
destination (including post-reload landing place names) and overworld planet
map over an observed field, verified on the zero-ROM sandbox pack (`software_field_camp`,
`software_field_shop`, `software_field_guild`, `software_field_destination`,
`software_field_world_map`) without oracle captures for the guild, destination
or world map screens.
