//! Renderer-owned records emitted by scene transcriptions.
//!
//! These are deliberately data, not a second scene interpreter. The retail
//! routines write VDP windows, palette words and temporary field objects
//! directly; the headless runtime keeps those writes observable without
//! making the field core own VRAM.

use std::borrow::Cow;

use crate::scene::ActorRef;
use crate::state::CharId;

/// ROM-backed presentation assets named by the retail source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentationAsset {
    /// The Meseta window tile string used by the Aiedo shop scene.
    WinTilesMeseta,
    /// The second shopkeeper portrait loaded by the same scene.
    ShopkeeperDialPortrait2,
}

/// What a [`crate::SceneOp::PanCamera`] frames: `Event_MoveCamera`'s `d0`/`d1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraSubject {
    /// Literal operands, in pixels.
    At {
        /// `d0`.
        x: i32,
        /// `d1`.
        y: i32,
    },
    /// An object's live `$30`/`$34`, read when the op runs.
    Actor(ActorRef),
    /// An object's live `$30` and a literal `d1`: `Event_WreckageEngine`'s
    /// `move.w $30(a0), d0 / move.w #$1F0, d1`.
    ActorX {
        /// Whose X.
        actor: ActorRef,
        /// `d1`.
        y: i32,
    },
    /// An object's live `$30` plus `dx`, and its `$34`:
    /// `Event_TylerGraveOpening`'s `move.w $30(a4), d0 / addq.w #4, d0`, the
    /// camera's lead past the leader (`$06FCC6`).
    ActorShifted {
        /// Whose position.
        actor: ActorRef,
        /// Added to `d0`.
        dx: i32,
    },
}

/// One renderer-owned operation preserved by a scene transcription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresentationOp {
    /// Zio's object-update loop, distinct from the map-only palette waits.
    BarrierBeamUpdates {
        /// Corrected number of object-update/VInt iterations.
        frames: u16,
        /// Clear all four render flag bit-1 latches before the first update.
        reveal: bool,
    },
    /// `FieldRoutine_Cutscene`'s zero return reaching `GameMode_LoadFieldMap`
    /// (`ps4.asm:120745-120746`, `:107505-107635`): the scene is over for the
    /// renderer, the field map is loaded under black, and `Pal_FadeIn`
    /// reveals it. The runtime owns the frames and emits this op once, where
    /// the reload begins; the renderer draws nothing else for the return.
    FieldReload {
        /// Black frames before the fade: the return's VInt and the map-load
        /// work, measured per map (`scenes::field_reload`).
        setup: u16,
        /// `Pal_FadeIn`'s frames, 16, or 0 when `Map_Load_Flags` bit 7 skipped
        /// it (`ps4.asm:107628`).
        fade: u16,
    },
    /// `FieldRoutine_PlaceName`'s window, up for the retail 124 frames
    /// (`ps4.asm:136552-136646`) when the travel table names the pair
    /// (`Field_Map_Index`, `Field_Map_Index_2`).
    PlaceNameWindow,
    /// Hide or show a party sprite while a scene-owned object replaces it.
    SetCharacterVisible {
        /// Character id, independent of party order.
        who: CharId,
        /// Whether the ordinary sprite is drawn.
        visible: bool,
    },
    /// `Pal_VariableFadeToRed`: all 64 palette entries, eight stages.
    FadeToRed {
        /// `$ED52` delay byte: each stage lasts this value plus one VBlanks.
        /// The historical field name is retained for scene-data compatibility.
        lines: u8,
    },
    /// `Pal_VariableFadeFromRed`: restore the saved green and blue components.
    FadeFromRed {
        /// `$ED52` delay byte, as in `FadeToRed`.
        lines: u8,
    },
    /// `Map_LoadChunks` after an in-place map update.
    ReloadMapChunks,
    /// Standalone `jsr Field_UpdateObjects` (`$0447D8`), e.g.
    /// `Event_EclipseTorchUsed` `$070430` before `RefreshPlaneBG` /
    /// `DMAPlane_B_VInt`, advancing field and effect objects by one pass
    /// without running `RunMapUpdates` or spending a frame wait.
    UpdateFieldObjects,
    /// Decompress a scene-owned field asset into the retail RAM scratch area.
    /// The field core does not own that scratch area, but retaining the source
    /// and destination makes the cartridge write auditable for a renderer.
    LoadSceneAsset {
        /// ROM source label/address.
        source_rom_addr: u32,
        /// Destination RAM address.
        destination_ram: u32,
    },
    /// `Field_LoadSprites`/`Field_BuildSprites` followed by the VInt prep used
    /// when the scene rebuilds the live sprite table.
    RebuildSprites,
    /// `Event_MonsenEarthquake`'s shake (`loc_6E11E`, `loc_6E634`): for
    /// `frames` frames, a table entry goes to the four
    /// `Camera_*_Step_Counter` words and `SFXID_GraveOpening` sounds on every
    /// fourth. The scene waits the frames itself; the runtime moves the camera.
    Quake {
        /// How many frames.
        frames: u16,
        /// `loc_6E634` begins on `loc_6E73A`, two frames that also shake Y,
        /// before falling to `loc_6E6B6` like the plain one.
        opening: bool,
    },
    /// Destroy one retail dialogue/window layer.
    WindowDestroy {
        /// The `Window_Render_Mode` byte written before the call.
        render_mode: u8,
    },
    /// Save the five party sprite X positions and park them at a fixed X.
    SavePartySpriteX {
        /// The parked X position.
        parked_x: u16,
    },
    /// Restore the five party sprite X positions saved by the scene.
    RestorePartySpriteX,
    /// `move.w #$8C89, (a6)` / `move.w #$8C81, (a6)`: VDP register 12 with
    /// shadow/highlight on or off (`Event_ZioNurvus`, `$06F2FA`, `$06F3AA`).
    ShadowHighlight {
        /// Register 12's `$08` bit.
        enabled: bool,
    },
    /// Write two consecutive palette words.
    SetPaletteWords {
        /// Word offset from `Palette_Table_Buffer`: the `lea`/displacement
        /// byte offset halved.
        offset: u16,
        /// First word.
        first: u16,
        /// Second word.
        second: u16,
    },
    /// Write `Game_Mode_Routine` for the shop transition.
    SetGameMode {
        /// Retail mode value.
        mode: u8,
    },
    /// Clear `Joypad_Held` before rebuilding the field sprites.
    ClearHeldInput,
    /// Create one retail dialogue/window layer.
    WindowCreate {
        /// The `Window_Render_Mode` byte written before the call.
        render_mode: u8,
    },
    /// Load a window tile string into the retail window layout.
    LoadWindowTiles {
        /// Window-group record read by the cartridge.
        group: u8,
        /// Destination VRAM word address.
        vram: u16,
        /// The priority bit passed to the loader.
        priority: u8,
        /// ROM asset selected by the source.
        asset: PresentationAsset,
    },
    /// Decompress a portrait into its retail tile number.
    LoadPortrait {
        /// ROM asset selected by the source.
        asset: PresentationAsset,
        /// Destination tile number.
        tile: u16,
    },
    /// Draw the portrait mapping onto Plane A.
    DrawPortrait {
        /// Mapping table ROM address (`loc_2A2B36`).
        mapping_rom_addr: u32,
        /// Destination X tile.
        x: u8,
        /// Destination Y tile.
        y: u8,
        /// Width in tiles.
        width: u8,
        /// Height in tiles.
        height: u8,
    },
    /// Add a character macro after constructing its field object.
    AddMacro {
        /// Party slot passed to `Event_AddMacro`.
        slot: usize,
    },
    /// Set a temporary object's destination without claiming it as a map NPC.
    SetObjectDestination {
        /// Field-object slot.
        slot: usize,
        /// Destination X in pixels.
        x: i32,
        /// Destination Y in pixels.
        y: i32,
    },
    /// Give a scene-created object a destination its routine walks to:
    /// `FieldObj_GetAutoInput` closes one gap first, then the other, one cell
    /// at a time at the normal step (`$0200`, two pixels a frame). The scene's
    /// own wait carries the frames; the object walks beside it.
    WalkObject {
        /// Field-object slot.
        slot: usize,
        /// Destination X in pixels.
        x: i32,
        /// Destination Y in pixels.
        y: i32,
        /// Close the Y gap first: `Char_Move_Flags` bit 1, which
        /// `FieldObj_GetAutoInput` (`ps4.asm:93234`) reads for every object,
        /// not only the party. It must match the scene's `SetFollowMode` in
        /// effect when the walk runs, which a test of every scene checks.
        y_first: bool,
    },
    /// Give a scene-created object constant step words that its routine adds
    /// every frame from now on (`FieldObj_UpdatePosition`), as
    /// `FieldObj_StripperCoat` does with `$FFFE`/`$FFFF` in the high words.
    DriftObject {
        /// Field-object slot.
        slot: usize,
        /// Signed 16.16 X step per frame.
        step_x: i32,
        /// Signed 16.16 Y step per frame.
        step_y: i32,
    },
    /// Write a raw retail `facing_dir` (`$6(a4)`) sequence selector word to a
    /// scene-created object, as `Event_StrippersAppearing` (`$073508`) writes
    /// `$10` to objects 1..=3 before spawning the coats.
    SetObjectFacingWord {
        /// Field-object slot.
        slot: usize,
        /// Retail facing/sequence table byte offset (`$00`, `$04`, `$08`, `$0C`, `$10`, ...).
        facing_word: u16,
    },
    /// Patch a dialogue record's portrait before opening it.
    SetDialoguePortrait {
        /// Dialogue entry whose record was patched.
        entry: u16,
        /// Retail portrait selector.
        portrait: u8,
    },
    /// A `trap #1` copy, `trap #0` clear or literal fill into one of the two
    /// palette buffers (`move.w (a0)+, (a1)+` per word: `Trap01Exception`).
    /// Every scene write of this shape targets `Palette_Table_Buffer`
    /// (`$FFFFFB00`) or `Palette_Table_Buffer_2` (`$FFFFFB80`); the runtime's
    /// CRAM model applies it.
    PaletteCopy {
        /// Where the words come from.
        source: PaletteSource,
        /// The buffer written. A copy past Live's end continues into Saved,
        /// its adjacent RAM buffer (boarding writes 17 words at word 48).
        destination: PaletteBuffer,
        /// First word written (and, for a buffer source, read).
        start: u8,
        /// Words written: the `trap #1` count plus one.
        words: u8,
    },
    /// Clear the field planes: before the staff roll text is drawn, after
    /// its fade back in (`ClearPlanes_A_B_Buf`, `$079CEE`), and
    /// `ClearPlaneABuf` in `Cutscene_ProfoundDarkness` (`$078D44`), which
    /// clears plane A's buffer only. The renderer hides the map either way;
    /// palette and sprites are untouched.
    ClearPlanes,
    /// A scene's own `jsr VDP_EnableDisplay` (`$04222E`): one `VInt_Prepare`
    /// frame with the display as it was, then the display-enable bit set
    /// (`ps4.asm:85943-85947`). `Pal_FadeIn` and `Pal_VariableFadeIn` make
    /// the same call inside their own ops. The census
    /// `scenes::display_calls_image` ties each record to its call.
    EnableDisplay,
    /// Clear the final Termi object banks and rebuild both plane maps before
    /// the `ArtNem_Fin` panel is uploaded.
    EndingFinaleFieldPrep {
        /// `Character_1` base address.
        character_ram: u32,
        /// Longwords cleared from the character bank.
        character_longs: u16,
        /// `Field_Obj_Secondary` base address.
        secondary_ram: u32,
        /// Longwords cleared from the secondary bank.
        secondary_longs: u16,
        /// Final scratch-object base address.
        scratch_ram: u32,
        /// Longwords cleared from the scratch bank.
        scratch_longs: u16,
        /// Plane-map width in tiles.
        plane_width: u8,
        /// Plane-map height in tiles.
        plane_height: u8,
        /// Retail `PlaneMapToRAM2` flags.
        plane_flags: u16,
    },
    /// Run the repeated DMA/VInt loop used by the ending's fade transition.
    DmaPlanesLoop {
        /// Corrected frame count.
        frames: u16,
    },
    /// What the retail `Pal_IncreaseTone` (`$58608`) / `VInt_Prepare` loop
    /// does to the palette: for `frames` VBlanks, on each frame whose
    /// `Main_Frame_Count & 3` is zero, every one of the 64 `Palette_Table_Buffer`
    /// words not already `$EEE` steps one tone per component toward white
    /// (each capped at `$E`; [`crate::palette::increase_tone`]). The record
    /// describes the palette only; the
    /// frames themselves are the scene's following [`crate::SceneOp::WaitFrames`]
    /// (`VInt_Prepare` with no map update), which the registry guard
    /// `every_palette_tone_loop_is_followed_by_its_frames` holds it to.
    PaletteIncreaseTone {
        /// Corrected loop count (the `dbra` count plus one): how many frames
        /// the tone steps over, not frames this record spends.
        frames: u16,
        /// Palette ranges the loop rewrites after every tone step, before the
        /// frame's `VInt_Prepare`, so they never brighten.
        holds: Cow<'static, [PaletteHold]>,
    },
    /// The `loc_58666` (`$058666`) / `VInt_Prepare` loop that follows a tone
    /// loop: for `frames` VBlanks, on each frame whose `Main_Frame_Count & 3`
    /// is zero, every one of the 64 `Palette_Table_Buffer` words steps each
    /// component one level back toward its copy in `Palette_Table_Buffer_2`
    /// ([`crate::palette::restore_tone`]). Blue included, and the step is on
    /// the whole word; it is not the recovery flash's restore. The frames are
    /// the scene's following [`crate::SceneOp::WaitFrames`].
    PaletteRestoreTone {
        /// Corrected loop count (`moveq #$27, d7`: 40).
        frames: u16,
    },
    /// `addi.w #add` on one `Palette_Table_Buffer` word
    /// (`Event_WreckageEngine`'s brightening screens, `$06DD6C`).
    AddPaletteWord {
        /// Word offset from `Palette_Table_Buffer`.
        offset: u16,
        /// Added to the word, as `addi.w` does (wrapping).
        add: u16,
    },
    /// `Event_Recovery`'s flash (`loc_6D3BA` and `loc_6D40A`, `ps4.asm:146867-146934`,
    /// ROM `$06D3BA..$06D467`): for `frames` VBlanks, on each frame whose
    /// `Main_Frame_Count & 3` is zero, every one of the first `words` words of
    /// `Palette_Table_Buffer` steps one tone, toward white (`brighten`: red and
    /// green up by one level until `$E`, [`crate::palette::flash_brighten`])
    /// or back toward its copy in `Palette_Table_Buffer_2` (red and green down
    /// by one until each equals the copy's, [`crate::palette::flash_restore`]).
    /// Blue is masked and kept by both. The frames themselves are the scene's following
    /// [`crate::SceneOp::WaitFrames`]: `VInt_Prepare` with no map update.
    PaletteToneFlash {
        /// Toward white, or back toward the saved buffer.
        brighten: bool,
        /// Palette words stepped: `move.w #$1F, d0`, the first two lines.
        words: u16,
        /// Corrected loop count (`moveq #$F, d7`: 16).
        frames: u16,
    },
    /// The Garuberk Tower eye's art cycle (`loc_6F91E`, `ps4.asm:148977-149019`,
    /// and its copy `loc_6F9BC`, `:149031-149073`): for `frames` VBlanks, on each
    /// frame whose `Main_Frame_Count` is even, step the ping-pong frame index in
    /// `$FFFFECF2` (0 to 2 and back; the direction in `$FFFFECF3`) and queue a
    /// DMA of that frame, `$9E0` bytes per frame from `RAM_Start`, `$4F0` words
    /// to the VRAM command `$4060`. The three frames are the art the scene
    /// decompressed first ([`PresentationOp::LoadSceneAsset`]); the frames
    /// themselves are the scene's following `WaitFrames`.
    GaruberkEyeArtCycle {
        /// Corrected loop count (`moveq #$3B, d7`: 60; `move.w #$77, d7`: 120).
        frames: u16,
    },
    /// `Pal_VariableFadeIn` (`$05B1B8`) / `Pal_VariableFadeOut` (`$05B168`)
    /// with the `$FFFFED52` delay byte. Each first copies all 64 words to
    /// `Palette_Table_Buffer_2`; the fade-in then clears the buffer and spends
    /// one `VDP_EnableDisplay` frame. A pass steps every nibble one level and
    /// waits `mode + 1` frames, and the loop ends on the pass that leaves the
    /// palette black (out) or changes nothing (in), so its length depends on
    /// the palette's contents: the scene blocks until the runtime, which holds
    /// the palette, releases it with the count
    /// ([`crate::SceneRunner::release_palette`]).
    VariablePaletteFade {
        /// True for fade-in, false for fade-out.
        fade_in: bool,
        /// Raw `Palette_Variable_Fade` mode value.
        mode: u8,
    },
    /// The same passes over the first two lines (32 words), as the Le Roof
    /// scenes fade: `Pal_VariableFadeOut_Lines_1_2` (`$05B222`) copies those
    /// words to `Palette_Table_Buffer_2` (`moveq #$1F, d7` / `trap #1`) and
    /// steps them down until all 32 are black; `Pal_VariableFadeToPal2`
    /// (`$05B26E`) copies, clears and enables nothing, and steps the live
    /// words up toward the second buffer from wherever they are, until a pass
    /// changes nothing. Each pass waits `mode + 1` frames. The scene blocks
    /// until the runtime releases it with the count
    /// ([`crate::SceneRunner::release_palette`]).
    TwoLinePaletteFade {
        /// True for `Pal_VariableFadeToPal2`, false for the fade-out.
        fade_in: bool,
        /// Raw `$FFFFED52` delay.
        mode: u8,
    },
    /// Rykros's six-step palette animation, `loc_78296` (`$078296..$0782D1`):
    /// for each delay byte of `loc_782D2` up to its `$FF`, nine words of the
    /// table at `source_rom_addr` (`$12` bytes a frame) go to
    /// `destination_ram`, then `VInt_Prepare` runs `delay + 1` times (`dbf
    /// d0`). The op blocks for every frame.
    RykrosPaletteCycle {
        /// ROM table containing the six nine-word palette frames.
        source_rom_addr: u32,
        /// Palette buffer address written by the helper.
        destination_ram: u32,
        /// Words copied for each frame.
        words_per_frame: u8,
        /// The `dbf` waits, already corrected to frame counts (each raw
        /// `loc_782D2` byte plus one).
        delays: Cow<'static, [u8]>,
    },
    /// Zio Fort's barrier ramp: `steps` writes of three consecutive palette
    /// words taken from one ROM table, `frame_delay` frames apart. The
    /// cartridge's loop reads `(a2)+`, `$C(a2)` and `$1A(a2)` with `a2`
    /// advancing two bytes per step (`Event_ZioFortBarrier`, `$06ED4E`), so
    /// the table holds the three interleaved series one after another.
    PaletteRampFromTable {
        /// ROM table the three series come from.
        source_rom_addr: u32,
        /// Palette buffer line the writes land in.
        destination_ram: u32,
        /// Table rows, one palette write each.
        steps: u8,
        /// `DoMapUpdateLoop` delay per step, already corrected to frames.
        frame_delay: u16,
    },
    /// Two-word table loop, used by `Event_PlateSysEngine`'s light
    /// (`loc_6E842`, `ps4.asm:147908-147920`) and Vahal Fort
    /// (`loc_7330C`, `ps4.asm:153068-153077`):
    /// `steps` passes over the word table at `source_rom_addr`. Each pass
    /// reads `move.w (a1)+, d0`; a negative word (`bpl` not taken) sends the
    /// pointer back to the table's start without spending the pass. The pass
    /// then writes `d0` and the word `second_skip` bytes past the advanced
    /// pointer to the two palette words at `offset`, and waits `frame_delay`
    /// frames (`loc_6E922`, `VInt_Prepare` only: no map update). The words
    /// are the cartridge's and live in the pack, never in source; expand them
    /// with [`crate::palette::palette_cycle_writes`]. The op blocks for all
    /// the passes. Vahal stops at its terminator; its fixed `steps` covers
    /// the non-negative rows and a separate wait records the terminator frame.
    PaletteCycleFromTable {
        /// ROM table the passes read.
        source_rom_addr: u32,
        /// Word offset from `Palette_Table_Buffer`, as [`Self::SetPaletteWords`].
        offset: u16,
        /// Bytes past the advanced pointer the second word is read from.
        second_skip: u8,
        /// `dbf` passes, already corrected (`moveq #$F, d7`: 16).
        steps: u8,
        /// Frames each pass waits.
        frame_delay: u16,
    },
    /// The Le Roof scenes' colour loops (`$070538`, `$070552`, `$070570` in
    /// `Event_MeetingLeRoof`; `$0783F2`, `$07840E` in `Cutscene_LeRoofAgain`):
    /// `frames` passes of `bsr loc_70638` then `VInt_Prepare`, with no map or
    /// object update. Each pass is one [`CounterCycle`] frame. The op blocks
    /// for every frame.
    CounterPaletteCycle {
        /// The cycle each pass runs.
        cycle: CounterCycle,
        /// `dbf` passes, already corrected (`move.w #$B3, d0`: 180).
        frames: u16,
    },
    /// `loc_705D6` (`$0705D6..$070625`), the Le Roof scenes' fade-in: `passes`
    /// passes, each blacking the `words` words from `offset` and lighting the
    /// last [`crate::palette::grow_in_lit`] of the `words` table words at
    /// `source_rom_addr` over the first of them
    /// ([`crate::palette::grow_in_words`]), then one [`CounterCycle`] frame,
    /// then `VInt_Prepare`; no map or object update. The op blocks for every
    /// pass.
    PaletteGrowIn {
        /// The ramp table (`loc_70626`).
        source_rom_addr: u32,
        /// Word offset from `Palette_Table_Buffer` (`+4`: word 2).
        offset: u16,
        /// Words the pass blacks and the table holds (`moveq #8, d1`: 9).
        words: u8,
        /// `dbf` passes, already corrected (`moveq #$46, d7`: 71).
        passes: u16,
        /// The cycle each pass runs after its writes.
        cycle: CounterCycle,
    },
    /// `loc_78ECE` (`$078ECE..$078F3D`, US `revision > 0`) in
    /// `Cutscene_ProfoundDarkness`: `passes` (`move.w #$257, d7`: 600) passes
    /// of `MapUpdate_TheEdgePart2_PalLine2` (`$055CDA`), `loc_55D78`
    /// (`$055D78`, vertical per-2-cell sine scroll into VSRAM and
    /// `Camera_Y_Pos_FG`), the `d6` countdown/flash body (`$078EE8..$078F31`:
    /// unmasked `addi.w #$222` on word 0, masked `addi.l #$02220222` on
    /// `Palette_Line_2` words 16..32, `SFXID_Tandle` on `d6 == 7`, and
    /// `UpdateRNGSeed2` reload `(roll & $7F) + 9` on `d6 == 0`), and
    /// `VInt_Prepare`, with neither `RunMapUpdates` nor `Field_UpdateObjects`.
    /// The op blocks for every pass.
    ProfoundDarknessFlashLoop {
        /// `dbf` passes, already corrected (`move.w #$257, d7`: 600).
        passes: u16,
        /// Initial `d6` countdown (`moveq #$10, d6`: 16).
        initial_countdown: u16,
    },
    /// A map object's whole-pixel position after one frame of
    /// `SceneOp::DriftNpcs` (`FieldObj_UpdatePosition`, `$04501C`). The
    /// runtime writes it to the field map so occupancy, collision and the
    /// renderer follow the drift frame by frame.
    NpcPixelPosition {
        /// The object's index in the map's object list.
        npc: usize,
        /// `curr_x_pos` integer word.
        x: i32,
        /// `curr_y_pos` integer word.
        y: i32,
    },
    /// Construct Raja Sick's temporary chest/object at `$C4C0`.
    RajaSickTemporaryObject {
        /// Field-object RAM address.
        ram_addr: u32,
        /// Retail object id.
        object_id: u16,
        /// Retail art tile.
        art_tile: u16,
        /// Corrected `DoMainUpdatesLoop` frame count.
        frames: u16,
    },
    /// Clear Raja's field-art byte in `Raja_Stats` after removal.
    RajaSickResetRaja {
        /// `Raja_Stats` RAM address.
        stats_ram: u32,
        /// Character whose roster record was reset.
        character: CharId,
        /// Byte offset cleared.
        art_offset: u8,
    },
    /// Recompute the four companion facings through `loc_77710`, using the
    /// live Raja object as the reference. The helper chooses the dominant
    /// axis and then updates/animates each field object; it is not a fixed
    /// `Face` operation.
    RajaSickArrangeParty {
        /// Character whose temporary object is the reference point.
        reference: CharId,
        /// Characters passed through the helper, in retail order.
        companions: Cow<'static, [CharId]>,
    },
    /// Load the three non-panel assets used by the retail credits renderer.
    EndingCreditsAssets {
        /// `ArtKos_SmallPlanet` and its VRAM byte address.
        small_planet_rom_addr: u32,
        /// Destination VRAM byte address for the small planet.
        small_planet_vram: u16,
        /// `ArtKos_LargePlanet` and its VRAM byte address.
        large_planet_rom_addr: u32,
        /// Destination VRAM byte address for the large planet.
        large_planet_vram: u16,
        /// `ArtNem_CreditFont` and its destination tile.
        credit_font_rom_addr: u32,
        /// Destination VRAM tile for the credit font.
        credit_font_tile: u16,
    },
    /// One of the three retail credits scroll loops.
    EndingCreditsStage {
        /// Stage number, one through three.
        stage: u8,
        /// `TextCounter` terminal value.
        scroll_delay: u16,
        /// Foreground camera increment per frame.
        foreground_step: u32,
        /// Background camera increment per frame.
        background_step: u32,
        /// Scratch mapping RAM read by `PlaneMapToRAM`.
        source_ram: u32,
        /// Plane rebuilt when the scroll crosses the `$13` bit.
        plane: CreditsPlane,
        /// Credit command table selected by the stage.
        commands_rom_addr: u32,
    },
    /// The credits' final palette ramp, `loc_7A0A6` (`$07A0A6..$07A0F9`):
    /// with `d5 = steps` and `d6 = 0`, the loop runs until `d6` reaches
    /// `steps` (`cmpi.w #$E, d6` / `bcc`, tested before each frame). On a
    /// frame whose `Main_Frame_Count & 7` is zero, step `d6` copies
    /// `primary_words` words from primary word `d5` to `primary_ram`
    /// (`trap #1`, `moveq #7, d7`) and, once `d6 - secondary_from` is not
    /// negative, `secondary_words` words from secondary word
    /// `(d6 - secondary_from) * 2` (`add.w d1, d1` twice: bytes) to
    /// `secondary_ram`; then `d6` steps up and `d5` down. Every frame ends in
    /// `VInt_Prepare`, so the loop spends the frames up to and including its
    /// last step's, which depend on the frame count: the scene blocks until
    /// the runtime releases it ([`crate::SceneRunner::release_palette`]).
    EndingCreditsPaletteRamp {
        /// First palette table (`loc_7A274`).
        primary_rom_addr: u32,
        /// Its destination (`Palette_Table_Buffer+$24`).
        primary_ram: u32,
        /// Words a step copies from it (`moveq #7, d7`: eight).
        primary_words: u8,
        /// Secondary two-word table (`loc_7A2A0`).
        secondary_rom_addr: u32,
        /// Its destination (`Palette_Table_Buffer+$3C`).
        secondary_ram: u32,
        /// Words a step copies from it (`moveq #1, d7`: two).
        secondary_words: u8,
        /// The first step that copies from it (`subi.w #9, d1` / `bmi`).
        secondary_from: u8,
        /// Steps in the loop, and `d5`'s start (`moveq #$E, d5`).
        steps: u8,
    },
    /// `loc_79C8E` (`$079C8E..$079CAD`), the staff roll's fade out of one
    /// word: on a frame whose `Main_Frame_Count & 7` is zero (`move.b
    /// (Main_Frame_Count+1).w, d1` / `andi.w #7, d1`), the word less `step`
    /// (`subi.w`, word width); a zero result ends the loop unstored (`beq`)
    /// and with no frame, any other is stored. Every other frame is a
    /// `VInt_Prepare`. The length depends on the word and the frame count,
    /// so the scene blocks until the runtime releases it
    /// ([`crate::SceneRunner::release_palette`]).
    EndingStaffRollFadeOut {
        /// Byte offset of the word in `Palette_Table_Buffer` (`$5E`).
        palette_offset: u16,
        /// The decrement (`subi.w #$222`).
        step: u16,
    },
    /// `loc_79CCA` (`$079CCA..$079CED`), its fade back in: the same loop with
    /// `addi.w #step`, ending unstored, with no frame, on the step whose sum
    /// has `target_bit` set (`btst #$C, d1` / `bne`).
    EndingStaffRollFadeIn {
        /// Byte offset of the word in `Palette_Table_Buffer` (`$5E`).
        palette_offset: u16,
        /// The increment (`addi.w #$222`).
        step: u16,
        /// The bit whose sum ends the loop (`$C`).
        target_bit: u8,
    },
    /// The final Termi panel and palette upload after the credits scroll.
    EndingFinale {
        /// `ArtNem_Fin` source.
        art_rom_addr: u32,
        /// Destination tile.
        art_tile: u16,
        /// `loc_1DF52C` Enigma mapping.
        mapping_rom_addr: u32,
        /// Destination VRAM word address.
        mapping_vram: u16,
        /// `loc_1DF59A` palette line.
        palette_rom_addr: u32,
        /// Palette words copied.
        palette_words: u8,
        /// `loc_58666` lightning/update iterations.
        lightning_frames: u8,
    },
}

impl PresentationOp {
    /// The frames a palette loop that waits inside its own body spends, so
    /// the scene blocks for them: `loc_6ED4E`'s barrier ramp (`steps` passes
    /// of `frame_delay`), `loc_6E842`'s engine light (the same) and
    /// `loc_78296`'s Rykros cycle (the sum of its delays, each already the
    /// frames its `dbf` spends). `None` for every other record.
    #[must_use]
    pub fn palette_loop_frames(&self) -> Option<u16> {
        match self {
            Self::PaletteRampFromTable {
                steps, frame_delay, ..
            }
            | Self::PaletteCycleFromTable {
                steps, frame_delay, ..
            } => Some(u16::from(*steps) * *frame_delay),
            Self::RykrosPaletteCycle { delays, .. } => {
                Some(delays.iter().map(|&delay| u16::from(delay)).sum())
            }
            Self::CounterPaletteCycle { frames, .. } => Some(*frames),
            Self::PaletteGrowIn { passes, .. } | Self::ProfoundDarknessFlashLoop { passes, .. } => {
                Some(*passes)
            }
            _ => None,
        }
    }
}

/// `loc_70638` (`$070638..$070671`): one frame of the Le Roof scenes' colour
/// cycle. On a frame whose `Main_Frame_Count & 3` is zero, the index byte
/// `$FFFFECF3` (the runtime's map-update counter that map programs share)
/// restarts at 0 once it reaches `entries`, table word `index` goes to
/// `Palette_Table_Buffer` word `offset` and table word `index + entries` to
/// `offset + 1`, and the index steps ([`crate::palette::counter_cycle_step`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterCycle {
    /// The two series, one after the other (`loc_70672`).
    pub source_rom_addr: u32,
    /// Word offset from `Palette_Table_Buffer` (`$16(a1)`: word 11).
    pub offset: u16,
    /// Words in each series (`cmpi.b #$B`; the second read is `$16` bytes on).
    pub entries: u8,
}

/// One per-frame `trap #0`/`trap #1` write a
/// [`PresentationOp::PaletteIncreaseTone`] loop makes after `Pal_IncreaseTone`
/// (`$058608`) and before `VInt_Prepare` so a palette range never brightens:
/// - `Pal_Init_Line_3` (`$00296300`) over `Palette_Line_3` (`$FFFFFB40`, 16
///   words) in `Event_EnterAngerTower` (`$07383A`), `Event_ReFaze`
///   (`$07169A`/`$0716C0`), `Event_DeVarsDefeated` (`$07178A`/`$0717B0`) and
///   `Event_SaLewsDefeated` (`$071852`/`$071878`);
/// - `trap #0` black (`Fill(0)`) over lines 0–1 (`$FFFFFB00`, 32 words) in
///   `Event_ReFaze` (`$071690`);
/// - `*(Map_Palettes_Addr)` (`MapLines`) over lines 0–1 (`$FFFFFB00`, 32
///   words) in `Event_DeVarsDefeated` (`$07177A`) and `Event_SaLewsDefeated`
///   (`$071842`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteHold {
    /// Where the held words come from (`Rom`, `Fill` or `MapLines`).
    pub source: PaletteSource,
    /// The `Palette_Table_Buffer` address they are written to.
    pub destination_ram: u32,
    /// Words written (`trap #1` copies `d7 + 1`; `trap #0` clears
    /// `2 * (d7 + 1)` words).
    pub words: u8,
}

/// One of the two palette buffers a scene writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteBuffer {
    /// `Palette_Table_Buffer` (`$FFFFFB00`), the words `VInt` uploads to CRAM.
    Live,
    /// `Palette_Table_Buffer_2` (`$FFFFFB80`), the copy fades and restores
    /// step back toward.
    Saved,
}

impl PaletteBuffer {
    /// The buffer at a work-RAM address, when it is one of the two.
    #[must_use]
    pub const fn at(ram: u32) -> Option<Self> {
        match ram {
            0xFFFF_FB00 => Some(Self::Live),
            0xFFFF_FB80 => Some(Self::Saved),
            _ => None,
        }
    }
}

/// Where a [`PresentationOp::PaletteCopy`] or [`PaletteHold`] reads its words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteSource {
    /// The same words of a palette buffer.
    Buffer(PaletteBuffer),
    /// A ROM palette the pack carries (`presentation/panels.json`).
    Rom(u32),
    /// One literal value in every word (`trap #0` writes zero).
    Fill(u16),
    /// The current map's lines 0–1 (`*(Map_Palettes_Addr)`, up to 32 words,
    /// matching `loc_53F14` and the leading 32 words of
    /// `MapRecord::map_update_palette`).
    MapLines,
}

/// Plane selected by a credits scroll stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreditsPlane {
    /// Plane A is the foreground text plane.
    A,
    /// Plane B is the star field/background plane.
    B,
}

/// `move.b #mode, ($FFFFED52).w` then `jsr Pal_VariableFadeOut`/`In`
/// (`$05B168`/`$05B1B8`): [`PresentationOp::VariablePaletteFade`].
pub(crate) const fn variable_fade(fade_in: bool, mode: u8) -> crate::SceneOp {
    crate::SceneOp::Presentation(PresentationOp::VariablePaletteFade { fade_in, mode })
}

/// `trap #1` of all 64 words from `Palette_Table_Buffer_2` back to
/// `Palette_Table_Buffer` (`move.w #$3F, d7`): the restore after a
/// palette effect.
pub(crate) const RESTORE_PALETTE: crate::SceneOp =
    crate::SceneOp::Presentation(PresentationOp::PaletteCopy {
        source: PaletteSource::Buffer(PaletteBuffer::Saved),
        destination: PaletteBuffer::Live,
        start: 0,
        words: 64,
    });

/// The same 64 words the other way, saving the live palette first.
pub(crate) const SAVE_PALETTE: crate::SceneOp =
    crate::SceneOp::Presentation(PresentationOp::PaletteCopy {
        source: PaletteSource::Buffer(PaletteBuffer::Live),
        destination: PaletteBuffer::Saved,
        start: 0,
        words: 64,
    });
