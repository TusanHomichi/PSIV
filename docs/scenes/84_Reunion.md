# `Cutscene_Reunion`

- **Retail bytes:** `$078A7C..$078D2F` inclusive, 692 bytes.
- **Pointer:** `CutscenePtrs[$1F]`; scene `$801F`.
- **Trigger:** `RunEventsJmpTbl[$50]`, Elsydeon `$D9` set and Reunion `$DA`
  clear.
- **Data:** `dezo_endgame.rs`, `REUNION` (38 ops).

## Clone audit

The retail `grand_cross=0` cutscene table selects this body; the hack-only body
is excluded. ROM range: `$078A7C..$078D30` exclusive end.

## Retail transcription

| Ops | ROM offsets | Retail primitive / literal | Scene record |
|---:|---|---|---|
| 0 | `$078A7C..$078A8D` | `Event_MoveCharacter` on `Character_1` to `($1E0,$1C0)` | `MoveActorTo` (`wait: true`) |
| 1 | `$078A8E..$078A9D` | non-blocking `$38`/`$3A` destination write on `$FFFFC300` (`NPCKyraSpaceport`, slot 0) to `($1E0,$1B0)` | `SetActorDest` |
| 2 | `$078A9E..$078AAF` | `Event_MoveObjectStatic` (`$05AA46`, call `$078AAA`) on `$FFFFC340` (`NPCRajaSpaceport`, slot 1) to `($1F0,$1B0)`: do-while `Field_UpdateObjects` + `RunMapUpdates` + `VInt_Prepare`, static camera | `MoveObjectStatic` |
| 3-13 | `$078AB0..$078AFF` | `DoMapUpdateLoop` (40), `InitVRAMAndCRAM`, fade-in, panel `$13D`, dialogue `0`, takeoff waits (60 + 60), `InitVRAMAndCRAM` | wait/presentation/dialogue |
| 14-29 | `$078B0A..$078C07` | set `World_Index = 0`, load Mota Spaceport (`$0BF`), Machine Center music, fade-in, move Chaz to `($1E0,$190)`, `Wait(40)`, panels `$13F`/`$13E`, dialogue `1` | world/map/actor/presentation/dialogue |
| 30-37 | `$078C08..$078D2F` | set Reunion `$DA`, reload Mota Spaceport, configure Hahn/Gryz/Demi/Raja/Kyra equipment, `Return(0)` | flag/map/roster equipment |

