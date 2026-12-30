# `Event_StrengthTowerTop`

- **Retail bytes:** `$070E4E..$071101` inclusive, 692 bytes.
- **Pointer:** `EventPtrs[$5E]`; event `$005E`.
- **Trigger:** `RunEventsJmpTbl[$49]`, Strength Tower top `$E2` clear.
- **Data:** `dezo_endgame.rs`, `STRENGTH_TOWER_TOP` (27 ops).

## Clone audit

The retail `grand_cross=0` EventPtrs body is transcribed; Grand Cross-only
code is excluded. ROM range: `$070E4E..$071102` exclusive end. The closing
pan back to `Character_1` at `$0710E4` remains tracked by `#565`.

## Retail transcription

| Ops | ROM offsets | Retail primitive / literal | Scene record |
|---:|---|---|---|
| 0-10 | `$070E4E..$070F09` | camera to `($1F0,$1C8)` speed 1; 60-frame `DoMainUpdatesLoop`; four 15-frame waits preceding the four `$2AC` spawns (`$C580..$C640`, slots 10..=13); 39-frame wait | camera/wait/object |
| 11-16 | `$070F0A..$070F65` | 4/60/30-frame `DoMainUpdatesLoop` waits; two 8-pass `Event_StepObject` calls (`$070F44/$070F58`, `$C440/$C480`, slots 5..=6, `d1=$10000`, map updates without `Field_UpdateObjects`); 20-frame wait | wait/step |
| 17-21 | `$070F66..$071051` | `SFXID_FireBreath` (`$C2`), 48- and 6-frame `DoMainUpdatesLoop` waits, `SFXID_Efess` (`$C3`), 8-frame wait | SFX/wait |
| 22-26 | `$071052..$071101` | camera to `($1F0,$270)` speed 8; `SFXID_EnemyKilled` (`$B9`), 30- and 60-frame `DoMainUpdatesLoop` waits; set `$E2` (`$0710E4` closing pan deferred to `#565`) | camera/SFX/wait/flag |

