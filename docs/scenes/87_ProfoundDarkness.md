# `Cutscene_ProfoundDarkness`

- **Retail bytes:** `$078D30..$078F3D` inclusive, 526 bytes.
- **Pointer:** `CutscenePtrs[$20]`; scene `$8020`.
- **Trigger:** `RunEventsJmpTbl[$53]`, Profound Darkness `$E8` clear at
  `y=$160`.
- **Data:** `dezo_endgame.rs`, `PROFOUND_DARKNESS` (22 ops).

## Clone audit

The retail `grand_cross=0` cutscene body is selected. The Grand Cross body is
excluded. ROM range: `$078D30..$078F3E` exclusive end.

## Retail transcription

| Ops | ROM offsets | Retail primitive / literal | Scene record |
|---:|---|---|---|
| 0-7 | `$078D30..$078E45` | teleport SFX, `Pal_VariableFadeOut` (`$ED52` 1, `$078D3E`), `ClearPlaneABuf` (`$078D44`), zero FG camera (`$078D4A`), art `$1DD566` tile `$20E`, Enigma picture `$1DE03A` (`$620E`) to `$FFFF8198` (`(96, 24)`), `Character_1..5` V-formation facing Up (`$078D8C..$078E36`), DMA | SFX/`VariablePaletteFade` out/`ClearPlanes`/`SetCameraPos`/`LoadArt`/`LoadSceneAsset`/`PlacePartyFormation`/`DmaPlanes` |
| 8-10 | `$078E46..$078E69` | `Palette_Table_Buffer_2`'s 64 words back to the buffer (`moveq #$3F, d7` / `trap #1`), teleport SFX, `Pal_VariableFadeIn` (`$ED52` 7, `$078E64`) | `PaletteCopy`/SFX/`VariablePaletteFade` in |
| 11-12 | `$078E6A..$078E75`, `$078ECE..$078F3D` | stop all (`$FE`), `bsr.w loc_78ECE` (`move.w #$257, d7` = 600 passes, `moveq #$10, d6` = 16): `MapUpdate_TheEdgePart2_PalLine2` (`$055CDA`), `loc_55D78` (`$055D78`), US `revision > 0` `$0222` flashes on word 0 + `Palette_Line_2`, `SFXID_Tandle` (`$CE`) on `d6 == 7`, `UpdateRNGSeed2` countdown reload `(roll & $7F) + 9` on `d6 == 0`, `VInt_Prepare` | `PlaySound`/`ProfoundDarknessFlashLoop { passes: 600, initial_countdown: 16 }` (`VIntOnly`, no `RunMapUpdates`) |
| 13-16 | `$078E76..$078EA1` | `move.w #$8B00, (a6)` and zero FG/BG camera words (`$078E7A..$078E8B`), Black Blood music (`$A8`), `jsr VInt_Prepare` (`$078E94`), `Event_GetAndRunDialogue2` (`$03`, `$078E9A`) | `SetCameraPos(0, 0)`/`PlaySound`/`WaitFrames(1)`/retained dialogue |
| 17-21 | `$078EA2..$078ECC` | set `$E8`, `Saved_Sound_Index = $FE`, map flags `$88`, final event battle `$1A`, return `0` | flag/saved music/map flags/battle/return |

The cartridge calls no `InitVRAMAndCRAM` here: `ClearPlaneABuf` clears plane
A's buffer, and the fade-in returns to the palette the fade-out saved. The
native shell hides the field map at `ClearPlanes` (plane B included), draws
the decoded `$1DE03A` picture at `(96, 24)` on CRAM line 3, and places the
party in its five-slot V-formation facing Up. `ProfoundDarknessFlashLoop` runs
`loc_78ECE`'s 600 `VInt_Prepare`-only passes without calling `RunMapUpdates`
(`MapUpdate_TheEdgePalLine1` stays idle), updating `Palette_Line_2`/backdrop
CRAM, `loc_55D78`'s VSRAM scroll writes and `Camera_Y_Pos_FG`, `SFXID_Tandle`,
and `UpdateRNGSeed2`; the release tick clears the vertical-scroll staging
state (`$078E76`) before `SetCameraPos { x: 0, y: 0 }` zeroes the camera.

The scene stops at the battle request. The retail `$8021` ending body is a
separate final presentation surface and is recorded as an explicit boundary,
not silently represented as a fake return edge.

The dialogue call is `Event_GetAndRunDialogue2` (`$5ACDC`), the retained window
(`retained(3)`): see [the Dialogue2 audit](DIALOGUE_CALLERS.md#the-dialogue2-audit).
