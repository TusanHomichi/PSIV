# `Event_ReFaze`

- **Retail bytes:** `$07157A..$071759` inclusive, 480 bytes.
- **Pointer:** `EventPtrs[$63]`; event `$0063`.
- **Trigger:** `RunEventsJmpTbl[$4E]`, Alys Fight `$E4` set and ReFaze `$E1`
  clear.
- **Data:** `dezo_endgame.rs`, `REFAZE` (41 ops).

## Clone audit

Retail `grand_cross=0` selects the EventPtrs body. The clone's Grand Cross
alternative is excluded. ROM range: `$07157A..$07175A` exclusive end.

## Retail transcription

| Ops | ROM offsets | Retail primitive / literal | Scene record |
|---:|---|---|---|
| 0-9 | `$07157A..$0715E7` | dialogue `$09`, `DoMapUpdateLoop` waits (`40`/`20`/`20`), facing writes (`#164`), stop music (`$FB`), `$ED52 = 5` + `Pal_VariableFadeOut_Lines_1_2` (`$0715DA`), `DoMapUpdateLoop` (`60`) | dialogue/actor/SFX, `TwoLinePaletteFade` out, `Wait` |
| 10-22 | `$0715E8..$07167B` | `trap #1` 64 words (`Live` -> `Saved`), object `$2C0` (`FieldObj_ReFaze`, `$0501C6`/`$050246`, alternating words 54–59 between `$0EEE` and Anger Tower F2's six field words during the first 50 `Field_UpdateObjects` passes) + `DoMainUpdatesLoop($3E)` (63), `$0EEE` fill on `Palette_Table_Buffer+$6C` (6 words), `DoMapUpdateLoop(7)` (8), `loc_58666` restore (`$071636`, 64 VInt-only frames), `SFXID_FireBreath` (`$C2`), `DoMainUpdatesLoop($87)` (136), `MusicID_Suspicion` (`$9F`), bare `VInt_Prepare` (`$071660`), resume dialogue and YES/NO choice (`tst.b (Yes_No_Option).w; beq.w loc_7173C`) | `SAVE_PALETTE`, `ObjectAnimation`, `WaitMainUpdates(63)`, `PaletteCopy`, `Wait(8)`, `PaletteRestoreTone(64)` + `WaitFrames(64)`, `PlaySound`, `WaitMainUpdates(136)`, `WaitFrames(1)`, `RunDialogueResume`, `BranchChoice` |
| 23-37 | `$07167C..$07173B` | YES arm: `TechID_Megid` in `techs+15` (`$07167C..$071685`), 40-frame `Pal_IncreaseTone` holding lines 0–1 black and line 2 `Pal_Init_Line_3` (`$071688`), 40-frame `Pal_IncreaseTone` holding line 2 (`$0716B8`), `DoMainUpdatesLoop(9)` (10, `$0716E8`), `*(Map_Palettes_Addr)` lines 0–1 copied into `Palette_Table_Buffer_2` (`$0716EE`), `SFXID_BarrierBroken` (`$E6`, `$0716FE`), 40-frame `loc_58666` restore (`$071708`), play/save `MusicID_Tower` (`$9A`), `$ED52 = 2` + `Pal_VariableFadeToPal2` (`$07172C`), set `$E1`, return `0` | `LearnTechnique`, two `PaletteIncreaseTone(40)` + `WaitFrames(40)`, `WaitMainUpdates(10)`, `PaletteCopy(MapLines -> Saved)`, `PlaySound(0xE6)`, `PaletteRestoreTone(40)` + `WaitFrames(40)`, `PlaySound`/`SetSavedMusic`, `TwoLinePaletteFade` in, flag, `Return(0)` |
| 38-40 | `$07173C..$071759` | NO arm: set `$E1`, event battle `$19`, return `1` | flag, `StartBattle(0x19)`, `Return(1)` |

