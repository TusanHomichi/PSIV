//! Oracle regeneration recipes shared by the certified presentation pairs.
//!
//! Each recipe pins a tracked tape under `oracle/tapes/`, any explicit RAM
//! fixture patches (`oracle/CAPTURE.md`, "Deterministic scene fixtures"), the
//! frame numbers dumped in one oracle run, and an optional retail comparison
//! crop (`Region`).

use super::types::{Recipe, Region};

/// All but the frame's top row and left column: the native field leaves the
/// first device pixel of each black, a shell edge separate from the palette or
/// scene surface these pairs certify (#409).
pub const FIELD_SURFACE_EDGE: Region = Region::new(1, 1, 319, 223);

/// The town list's own window, (18,13) 14x12 cells: the ITEM path's windows
/// around it are not this pair's to certify.
pub const TELEPORT_TOWNS_REGION: Region = Region::new(144, 104, 112, 96);

/// Teleport message window $45, (7,21) 26x5 cells, over the list's lower rows.
pub const TELEPORT_MESSAGE_REGION: Region = Region::new(56, 168, 208, 40);

/// Retained text window box: (3,20) 34x6 cells, in pixels.
pub const RETAINED_WINDOW_REGION: Region = Region::new(24, 160, 272, 48);

const TAPE_36_PATH: &str = "oracle/tapes/36_teleport_windows.tape";
const TAPE_36_PATCHES: &[&str] = &["7600:FFFFF410:84", "7600:FFFFF160:FFFF", "7600:FFFFF101:08"];

const TAPE_38_PATH: &str = "oracle/tapes/38_ending_elsydeon.tape";
const TAPE_38_PATCHES: &[&str] = &["7200:FFFFECA8:8021", "7200:FFFFEC20:000C"];

const TAPE_43_PATH: &str = "oracle/tapes/43_rykros_palette_cycle.tape";
const TAPE_43_PATCHES: &[&str] = &["7200:FFFFECA8:801B", "7200:FFFFEC20:000C"];

const TAPE_45_PATH: &str = "oracle/tapes/45_retained_window_battle.tape";
const TAPE_45_PATCHES: &[&str] = &[
    "7000:FFFFEC28:0073",
    "7000:FFFFEC2A:0000",
    "7000:FFFFEC4E:02",
    "7000:FFFFEF00:0008",
    "7000:FFFFF406:0120",
    "7000:FFFFF408:02C0",
    "7224:FFFFECA8:007D",
    "7224:FFFFEC20:000C",
];
const TAPE_45_BAND_FRAMES: &[u64] = &[7801, 7805, 7812];

/// Tape 28 enters MeetingRika by explicit fixture patches (`oracle/CAPTURE.md`,
/// "Deterministic scene fixtures").
pub const TAPE_28: Recipe<'static> = Recipe {
    name: "TAPE_28",
    tape: "oracle/tapes/28_meeting_rika_retail_probe.tape",
    patches: &[
        "7000:FFFFEC28:00AC",
        "7000:FFFFEC2A:0000",
        "7000:FFFFEC4E:02",
        "7000:FFFFEF00:0008",
        "7000:FFFFF406:01F0",
        "7000:FFFFF408:01A0",
        "7000:FFFFF40A:00010203",
        "7200:FFFFECA8:8007",
        "7200:FFFFEF00:000C",
    ],
    frames: &[7250],
    region: None,
};

/// The opening is certified through the title's real START (`Runtime::new_game`
/// then `Event_GameStart`), not a hand-built fixture: a fixture builds its own
/// state and rots when the map-entry triggers or the new-game state change
/// (#44). Tape 27 is the power-on-to-first-control schedule that produced both
/// frames (tape 01 is the same schedule and yields byte-identical frames).
pub const TAPE_27: Recipe<'static> = Recipe {
    name: "TAPE_27",
    tape: "oracle/tapes/27_opening_scene_presentation.tape",
    patches: &[],
    frames: &[4000, 5200],
    region: None,
};

/// Tape 32 is tape 07's battle, command idle at frame 25000, then Alys's
/// command strip (cursor on TECH) and technique window. Both frames come from
/// one oracle run (`oracle/tapes/32_battle_command_windows.tape`).
pub const TAPE_32: Recipe<'static> = Recipe {
    name: "TAPE_32",
    tape: "oracle/tapes/32_battle_command_windows.tape",
    patches: &[],
    frames: &[25134, 25400],
    region: None,
};

/// The same tape's command-idle frame with three status bytes patched in
/// `Character_Stats` one frame earlier: Chaz asleep ($08), Alys paralyzed ($02),
/// Hahn tech-sealed ($10). The patches are fixture operations (`oracle/CAPTURE.md`,
/// "Deterministic scene fixtures"), not tape input.
pub const TAPE_32_STATUS: Recipe<'static> = Recipe {
    name: "TAPE_32_STATUS",
    tape: "oracle/tapes/32_battle_command_windows.tape",
    patches: &[
        "24999:FFFFF516:08",
        "24999:FFFFF596:02",
        "24999:FFFFF616:10",
    ],
    frames: &[25000],
    region: None,
};

/// The other three status inks: Chaz poisoned ($01, CRAM line 0), Alys dead
/// ($04, line 2 and the death icon), Hahn asleep and sealed ($18).
pub const TAPE_32_STATUS_2: Recipe<'static> = Recipe {
    name: "TAPE_32_STATUS_2",
    tape: "oracle/tapes/32_battle_command_windows.tape",
    patches: &[
        "24999:FFFFF516:01",
        "24999:FFFFF596:04",
        "24999:FFFFF616:18",
    ],
    frames: &[25000],
    region: None,
};

/// Tape 33 is a forced battle: tape 07's own field prefix, with the three RAM
/// patches `python3 -m oracle.force --formation 0xD2` writes (the Passageway's
/// encounter group at the encounter, the seed word that lands the draw on
/// formation $D2, the map cells back), then its attack policy. Round 1 is the
/// two Zol slugs' Fusion; the options reopen over the MetaSlug about frame 25496.
pub const TAPE_33: Recipe<'static> = Recipe {
    name: "TAPE_33",
    tape: "oracle/tapes/33_zol_fusion_metaslug.tape",
    patches: &[
        "24795:FFFFEC28:0081",
        "24818:FFFFEF0C:000A",
        "24820:FFFFEC28:0015",
    ],
    frames: &[25560],
    region: None,
};

/// Tape 34's mid-round Zoran strike, after Alys has defended. The native
/// fixture queues those beats through Session rather than starting an art layer.
pub const TAPE_34: Recipe<'static> = Recipe {
    name: "TAPE_34",
    tape: "oracle/tapes/34_battle_enemy_attack.tape",
    patches: &[],
    frames: &[25370, 25371, 25378],
    region: None,
};

/// Tape 35 is tape 28's input schedule with the ship's destination menu entered
/// by explicit fixture patches (`Cutscene_InsideSpaceship`, event `$800D`, at the
/// Mota Spaceport with `EventFlag_AlysFound` set): frame 7000 reloads the map,
/// frame 7200 puts the field routine in Events with `Event_Index = $800D`. The
/// menu's windows are open by frame 7258 and the red cursor object and the
/// marker's palette blink then run free; frames 7283..7308 are one cursor-hidden
/// stretch whose frames are byte-identical, so frame 7293 is a settled target
/// (`docs/scenes/41_InsideSpaceship.md`, "Oracle timeline").
pub const TAPE_35: Recipe<'static> = Recipe {
    name: "TAPE_35",
    tape: "oracle/tapes/35_ship_destination_menu.tape",
    patches: &[
        "7000:FFFFEC28:00BF",
        "7000:FFFFEC2A:0000",
        "7000:FFFFEC4E:02",
        "7000:FFFFEF00:0008",
        "7000:FFFFF101:80",
        "7200:FFFFECA8:800D",
        "7200:FFFFEC20:000C",
    ],
    frames: &[7293],
    region: None,
};

/// Tape 36 is tape 22's prelude with three fixture patches, a TELEPIPE, every
/// Motavia town visited and `EventFlag_PrincipalConfession`, then ITEM, the
/// TELEPIPE and USE: frame 8090 is the settled town list
/// (`docs/field/TRAVEL.md`, "Teleport windows and effect").
pub const TAPE_36: Recipe<'static> = Recipe {
    name: "TAPE_36",
    tape: TAPE_36_PATH,
    patches: TAPE_36_PATCHES,
    frames: &[8090],
    region: Some(TELEPORT_TOWNS_REGION),
};

/// The same tape's teleport message after Down to MILE and Speak, settled from
/// 8300; its window $45, (7,21) 26x5 cells, over the list's lower rows.
pub const TAPE_36_MESSAGE: Recipe<'static> = Recipe {
    name: "TAPE_36_MESSAGE",
    tape: TAPE_36_PATH,
    patches: TAPE_36_PATCHES,
    frames: &[8340],
    region: Some(TELEPORT_MESSAGE_REGION),
};

/// Tape 37 is tape 28's input schedule with the Anger Tower entered by explicit
/// fixture patches (`Field_Map_Index` $FC from Rykros $2 at the doorway's cell,
/// `EventFlag_Elsydeon` $D9 set, a map reload at frame 7000); the map's own
/// trigger starts `Event_EnterAngerTower` ($99) and C taps close its dialogue.
/// `Pal_IncreaseTone` runs from about frame 7354; by 7374 lines 0, 1 and 3 are
/// white and stay so until the restore at 7394, while line 2, held at
/// `Pal_Init_Line_3`, keeps Chaz's colours (`docs/scenes/115_EnterAngerTower.md`).
pub const TAPE_37: Recipe<'static> = Recipe {
    name: "TAPE_37",
    tape: "oracle/tapes/37_anger_tower_barrier.tape",
    patches: &[
        "7000:FFFFEC28:00FC",
        "7000:FFFFEC2A:0002",
        "7000:FFFFEC4E:02",
        "7000:FFFFEF00:0008",
        "7000:FFFFF406:01F0",
        "7000:FFFFF408:0310",
        "7000:FFFFF11B:40",
    ],
    frames: &[7384],
    region: Some(FIELD_SURFACE_EDGE),
};

/// The same tape's message closing after the acknowledgement on 8355: frame
/// 8358 shows `DestroyAllWindows`'s third step, the blank window 18 cells wide
/// at column 11, with the meseta and the town list's foot uncovered beside it.
pub const TAPE_36_CLOSE: Recipe<'static> = Recipe {
    name: "TAPE_36_CLOSE",
    tape: TAPE_36_PATH,
    patches: TAPE_36_PATCHES,
    frames: &[8358],
    region: Some(TELEPORT_MESSAGE_REGION),
};

/// Tape 42 is tape 28's input schedule with `Event_Recovery` ($21) started by
/// fixture at frame 7200 on map $13, where tape 28 leaves Chaz. Its three
/// flashes (`loc_6D3BA` brightens, `loc_6D40A` restores, sixteen frames each)
/// step every fourth frame from 7202: the peaks hold 7214, 7246 and 7278.
/// Region covers rows 72 down, all but the first column: the map's wandering
/// NPC above stands where its own walk left it, which neither fixture pins,
/// and the native field's first column is black (#409).
pub const TAPE_42: Recipe<'static> = Recipe {
    name: "TAPE_42",
    tape: "oracle/tapes/42_recovery_flash.tape",
    patches: &["7200:FFFFECA8:0021", "7200:FFFFEC20:000C"],
    frames: &[7246],
    region: Some(Region::new(1, 72, 319, 152)),
};

/// Then the town list's own close: 8365 is its second step, 10 cells wide at
/// column 20, the field uncovered on both sides.
pub const TAPE_36_CLOSE_TOWNS: Recipe<'static> = Recipe {
    name: "TAPE_36_CLOSE_TOWNS",
    tape: TAPE_36_PATH,
    patches: TAPE_36_PATCHES,
    frames: &[8365],
    region: Some(TELEPORT_TOWNS_REGION),
};

/// Tape 38 is tape 28's input schedule with `Cutscene_Ending` ($8021) started by
/// fixture at frame 7200 (`Event_Index`, then the field routine to Events), Chaz
/// alone on map $13 where tape 28 leaves him. The first dialogue runs
/// `RunText3`, which reads no pad: it pages on its own and the tape's C taps
/// change nothing (#645). Frames 8930-8967 are byte-identical, the scene's
/// panels and its window settled, in the `$F9 99` before the Elsydeon break
/// whitens the screen.
pub const TAPE_38: Recipe<'static> = Recipe {
    name: "TAPE_38",
    tape: TAPE_38_PATH,
    patches: TAPE_38_PATCHES,
    frames: &[8930],
    region: None,
};

/// The same tape at the Elsydeon break's peak: `TextAction_ElsydeonBroken`
/// (`$06A76C`) tones every line up a `$222` step each fourth frame from 8968
/// and back from 8988; 8984-8987 hold the brightest, the backdrop at `$AAA`.
pub const TAPE_38_TONE: Recipe<'static> = Recipe {
    name: "TAPE_38_TONE",
    tape: TAPE_38_PATH,
    patches: TAPE_38_PATCHES,
    frames: &[8984],
    region: Some(FIELD_SURFACE_EDGE),
};

/// The same tape's first 60-frame `Pal_IncreaseTone` loop (`$078F9C`), after
/// the dialogue's last pages page on their own: `Palette_Table_Buffer` steps
/// `+$222` every fourth frame from 9896 (shown from 9897) and is white from
/// 9920 to the fade-out at 10086. With the `$F2` VInts and the measured
/// panel lag (#667), the native window is up through tick 2657, and the chosen
/// pins use t + 7236 through this loop. The fourth step matches 2672-2675;
/// 2674 sits inside it. Regions and oracle hashes stay fixed.
/// The scene retains the window and portrait through this loop (#636), so
/// all three pairs use the full 1,1,319,223 region.
pub const TAPE_38_LOOP: Recipe<'static> = Recipe {
    name: "TAPE_38_LOOP",
    tape: TAPE_38_PATH,
    patches: TAPE_38_PATCHES,
    frames: &[9893, 9910, 9950],
    region: Some(FIELD_SURFACE_EDGE),
};

/// Rykros's third cycle row: the planet has appeared but is still dark,
/// between the preceding message's close and the next window's open.
pub const TAPE_43: Recipe<'static> = Recipe {
    name: "TAPE_43",
    tape: TAPE_43_PATH,
    patches: TAPE_43_PATCHES,
    frames: &[8580],
    region: None,
};

/// The same run's tone before the cycle: `Pal_IncreaseTone` (`$078208`) adds
/// `$222` to every word each fourth frame, `Palette_Table_Buffer` first
/// stepping in frame 8143 (shown from 8144) and white from 8167, then
/// `loc_58666` (`$078222`) steps back to the saved copy from 8175, done at 8199
/// (shown from 8200). The native tone starts at tick 930 after three
/// explicit panel DMA frames (#595). Both routines still step on
/// `Main_Frame_Count` modulo four: the rise matches at 945, but the restore
/// still matches at 970. The fixture's dialogue schedule gives it a different
/// phase from the tape, so these are matching palette plateaus, not one tick
/// offset. The samples retain the untoned frame (8141), fourth step up (8157,
/// backdrop `$888`), third step back (8185, every word floored at `$888`),
/// and restored frame (8201). Region `1,1,319,223` excludes the shell edge (#409).
pub const TAPE_43_TONE: Recipe<'static> = Recipe {
    name: "TAPE_43_TONE",
    tape: TAPE_43_PATH,
    patches: TAPE_43_PATCHES,
    frames: &[8141, 8157, 8185, 8201],
    region: Some(FIELD_SURFACE_EDGE),
};

/// The same run's window after the tone (#625): `Event_RunDialogue3` opens the
/// box on frames 8203-8211 (2, 6 ... 34 cells), `TextCtrlCode_Portrait`'s
/// decompression lags 8212-8215, and 8216 draws Rika's portrait at the panel
/// position (24,112) with the first glyph. Three explicit panel DMA frames
/// precede the native tone; the portrait and first glyph now match at tick 1004.
pub const TAPE_43_PORTRAIT: Recipe<'static> = Recipe {
    name: "TAPE_43_PORTRAIT",
    tape: TAPE_43_PATH,
    patches: TAPE_43_PATCHES,
    frames: &[8216],
    region: None,
};

/// Zio Fort's second ramp row, with the frozen post-reveal beam mapping.
/// Reload fade-in (`0x001C`) keeps `Beam1.timer = 1` through 7180; field
/// control (`0x0000`) runs 7181..7201 so 7202 enters Event `$30` at 21
/// beam calls, and 57 in-scene calls reach `timer = 78` (`idx = 3`) at 7462.
pub const TAPE_44: Recipe<'static> = Recipe {
    name: "TAPE_44",
    tape: "oracle/tapes/44_zio_barrier_palette.tape",
    patches: &[
        "7000:FFFFEC28:0082",
        "7000:FFFFEC2A:0000",
        "7000:FFFFEC4E:02",
        "7000:FFFFEF00:0008",
        "7000:FFFFF406:02F0",
        "7000:FFFFF408:0380",
        "7000:FFFFF40A:0005030406",
        "7000:FFFFF10C:10",
        "7202:FFFFECA8:0030",
        "7202:FFFFEC20:000C",
    ],
    frames: &[7462],
    region: Some(FIELD_SURFACE_EDGE),
};

/// Tape 45: `Event_FractOozeFound` (`$7D`), whose text runs through
/// `Event_GetAndRunDialogue2` (`DialogueWindow::Retained`, #644), on Monsen with
/// Chaz alone at (288, 704). The last page ("It's coming for us!") is typed by
/// 7792; the C on 7799 ends it. The routine destroys nothing, so 7800 still shows
/// the window and Rika's portrait; from 7801 `loc_58498` covers them with a white
/// plane-A band, the portrait by 7805 and the window by 7812. The pair compares
/// the last page before the press, over the window's box: the field around it
/// carries a wandering NPC neither fixture pins.
pub const TAPE_45: Recipe<'static> = Recipe {
    name: "TAPE_45",
    tape: TAPE_45_PATH,
    patches: TAPE_45_PATCHES,
    frames: &[7797],
    region: Some(RETAINED_WINDOW_REGION),
};

/// The held page after the dismiss press (#665). The crops certify only the
/// named window/portrait or covered rows; the toned field remainder has a
/// separate deviation record.
pub const TAPE_45_PRESS: Recipe<'static> = Recipe {
    name: "TAPE_45_PRESS",
    tape: TAPE_45_PATH,
    patches: TAPE_45_PATCHES,
    frames: &[7800],
    region: Some(RETAINED_WINDOW_REGION),
};

/// Rika's retained portrait on the held dismiss-press frame (#665).
pub const TAPE_45_PORTRAIT: Recipe<'static> = Recipe {
    name: "TAPE_45_PORTRAIT",
    tape: TAPE_45_PATH,
    patches: TAPE_45_PATCHES,
    frames: &[7800],
    region: Some(Region::new(40, 104, 48, 48)),
};

/// First expanding plane-A entry band rows (#665).
pub const TAPE_45_BAND: Recipe<'static> = Recipe {
    name: "TAPE_45_BAND",
    tape: TAPE_45_PATH,
    patches: TAPE_45_PATCHES,
    frames: TAPE_45_BAND_FRAMES,
    region: Some(Region::new(0, 104, 320, 16)),
};

/// Expanding plane-A band covering the portrait rows (#665).
pub const TAPE_45_PORTRAIT_COVERED: Recipe<'static> = Recipe {
    name: "TAPE_45_PORTRAIT_COVERED",
    tape: TAPE_45_PATH,
    patches: TAPE_45_PATCHES,
    frames: TAPE_45_BAND_FRAMES,
    region: Some(Region::new(0, 72, 320, 80)),
};

/// Expanding plane-A band covering the dialogue window rows (#665).
pub const TAPE_45_WINDOW_COVERED: Recipe<'static> = Recipe {
    name: "TAPE_45_WINDOW_COVERED",
    tape: TAPE_45_PATH,
    patches: TAPE_45_PATCHES,
    frames: TAPE_45_BAND_FRAMES,
    region: Some(Region::new(0, 16, 320, 192)),
};

/// The same run's battle entry (#663, #679): white hold, fade from white,
/// then the two planes sweep in through `loc_6BA4`'s uploaded rows. The stage
/// is settled before `loc_B62A` rolls. Clone tick t shows frame t + 7286.
pub const TAPE_45_ENTRY: Recipe<'static> = Recipe {
    name: "TAPE_45_ENTRY",
    tape: TAPE_45_PATH,
    patches: TAPE_45_PATCHES,
    frames: &[7814, 7840, 7857, 7859],
    region: Some(FIELD_SURFACE_EDGE),
};

/// Event battle plane sweep and settled stage before the battle roll (#663, #679).
pub const TAPE_45_SWEEP: Recipe<'static> = Recipe {
    name: "TAPE_45_SWEEP",
    tape: TAPE_45_PATH,
    patches: TAPE_45_PATCHES,
    frames: &[7863, 7870, 7873],
    region: Some(FIELD_SURFACE_EDGE),
};

/// The name's first two cells and the first whole options window. The roll
/// runs on 7875; video shows its writes from 7876. One lag frame follows it.
pub const TAPE_45_OPTIONS: Recipe<'static> = Recipe {
    name: "TAPE_45_OPTIONS",
    tape: TAPE_45_PATH,
    patches: TAPE_45_PATCHES,
    frames: &[7876, 7891],
    region: Some(FIELD_SURFACE_EDGE),
};

/// Tape 07's ordinary encounter: fire 24777, white 24794-24821, uniform
/// fade steps 24822-24824. The selector fires just before session tick 30;
/// the result of a session tick is captured on the next tick. This certifies
/// the backdrop, not the later plane sweep (#679).
pub const TAPE_07_ENTRY: Recipe<'static> = Recipe {
    name: "TAPE_07_ENTRY",
    tape: "oracle/tapes/07_first_battle.tape",
    patches: &[],
    frames: &[24794, 24810, 24822, 24824],
    region: Some(FIELD_SURFACE_EDGE),
};

/// Tape 46: `Event_EclipseTorchUsed` (`$47`) on foot on Dezolis (#593). Frame 7000
/// reloads Dezolis ($001, `World_Index` 1) with Chaz at ($BA0, $F0), below the
/// trigger, `EventFlag_Snowstorm` ($80) and `EventFlag_Lashiec` ($9B) set; 7224 sets
/// `Event_Index`. The flashes fill the buffer white in frames 7353 and 7395 (shown
/// 7354-7356 and 7396; in the second, a snowstorm map update rewrites words
/// 19-22 before the restore). Clone ticks 152 and 194-196 show the native
/// fills. Only the white frames certify: the restore frames' plane A, sprites
/// and line 3 are panel `$10D`'s, which the pack does not decode (#413).
pub const TAPE_46: Recipe<'static> = Recipe {
    name: "TAPE_46",
    tape: "oracle/tapes/46_eclipse_torch_flash.tape",
    patches: &[
        "7000:FFFFEC28:0001",
        "7000:FFFFEC2A:0000",
        "7000:FFFFEC4E:02",
        "7000:FFFFEF00:0008",
        "7000:FFFFF400:0001",
        "7000:FFFFF406:0BA0",
        "7000:FFFFF408:00F0",
        "7000:FFFFF110:80",
        "7000:FFFFF113:10",
        "7224:FFFFECA8:0047",
        "7224:FFFFEC20:000C",
    ],
    frames: &[7355, 7396],
    region: Some(FIELD_SURFACE_EDGE),
};

/// Isolated #724 fixture: the cartridge rolls priority after a seed high-word
/// patch. Native starts at the recorded post-roll seed/count on tape 07's party.
pub const TAPE_07_PREEMPTIVE: Recipe<'static> = Recipe {
    name: "TAPE_07_PREEMPTIVE",
    tape: "oracle/tapes/07_first_battle.tape",
    patches: &["24840:FFFFEF0C:58B4"],
    frames: &[24842, 24849, 24850, 24886, 24887, 24894, 24897, 24900],
    region: Some(FIELD_SURFACE_EDGE),
};

/// Every distinct oracle regeneration recipe referenced by the pair table.
pub const RECIPES: &[&Recipe<'static>] = &[
    &TAPE_28,
    &TAPE_27,
    &TAPE_32,
    &TAPE_32_STATUS,
    &TAPE_32_STATUS_2,
    &TAPE_33,
    &TAPE_34,
    &TAPE_35,
    &TAPE_36,
    &TAPE_36_MESSAGE,
    &TAPE_37,
    &TAPE_36_CLOSE,
    &TAPE_42,
    &TAPE_36_CLOSE_TOWNS,
    &TAPE_38,
    &TAPE_38_TONE,
    &TAPE_38_LOOP,
    &TAPE_43,
    &TAPE_43_TONE,
    &TAPE_43_PORTRAIT,
    &TAPE_44,
    &TAPE_45,
    &TAPE_45_PRESS,
    &TAPE_45_PORTRAIT,
    &TAPE_45_BAND,
    &TAPE_45_PORTRAIT_COVERED,
    &TAPE_45_WINDOW_COVERED,
    &TAPE_45_ENTRY,
    &TAPE_45_SWEEP,
    &TAPE_45_OPTIONS,
    &TAPE_07_ENTRY,
    &TAPE_46,
    &TAPE_07_PREEMPTIVE,
];
