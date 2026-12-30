# `Event_CourageTowerTop`

- **Retail bytes:** `$071102..$071449` inclusive, 840 bytes.
- **Pointer:** `EventPtrs[$5F]`; event `$005F`.
- **Trigger:** `RunEventsJmpTbl[$4A]`, Courage Tower top `$E3` clear.
- **Data:** `dezo_endgame.rs`, `COURAGE_TOWER_TOP` (36 ops).

## Clone audit

Retail `grand_cross=0` selects this body; the clone's Grand Cross body is
excluded. ROM range: `$071102..$07144A` exclusive end. The `Event_UpdateObjFacing`
frame at `$07110A` remains `#164`; the final 30-frame wait at `$071426` and
closing pan back to `Character_1` at `$07143C` remain `#565`.

## Retail transcription

| Ops | ROM offsets | Retail primitive / literal | Scene record |
|---:|---|---|---|
| 0-2 | `$071102..$071127` | face leader up, camera to `($1F0,$1C0)` speed 1, 60-frame `DoMainUpdatesLoop` | actor/camera/wait |
| 3-13 | `$071128..$0711FF` | round 1: four `$2BC` spawns (`$C540..$C600`, slots 9..=12), two `SFXID_Foi` (`$BE`) writes, four 2-frame and one 15-frame `DoMainUpdatesLoop` waits | object/SFX/wait |
| 14-24 | `$071200..$0712D7` | round 2: four `$2BC` spawns (`$C540..$C600`, slots 9..=12), two `SFXID_Foi` (`$BE`) writes, four 2-frame and one 10-frame `DoMainUpdatesLoop` waits | object/SFX/wait |
| 25-35 | `$0712D8..$071449` | two `$2B4` spawns (`$C540/$C580`, slots 9..=10), `SFXID_Recovery`/`SFXID_LaserAttack`/`SFXID_EnemyKilled`, 40/2/8/20/30-frame `DoMainUpdatesLoop` waits, set `$E3` (`$071426..$071441` wait + closing pan deferred to `#565`) | object/SFX/wait/flag |

