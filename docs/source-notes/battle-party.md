# Party actions, items and battle flow

Scope: party-side battle behaviour — skills and items, rewards,
entering and leaving a battle, field ability recovery, and the
attack passes' draw counts.

Index: [source and provenance notes](README.md).

## 2026-11-24 — Inter-action battle RNG step in upfront round resolution (#585)

**DELIBERATE DEVIATION — single-VInt inter-action RNG step (`RoundRng`).**
On the cartridge, `UpdateRNGSeed` (`ps4.asm:86066-86092`) runs once per VInt
and `Main_Frame_Count` increments per VInt, so consecutive action beats in a
battle round execute tens of frames apart with distinct seeds and frame terms
([battle measurements](../battle/BATTLE_MEASUREMENTS.md#rng)). Because
`Runtime::battle_round` (`rust/psiv-runtime/src/battle_lifecycle.rs`) still
resolves an entire round synchronously upfront into `Vec<BattleEvent>` before
beat playback rather than suspending mid-round across VInts, keeping one frozen
`(seed, frame_count)` across the whole round caused 16-draw damage passes (one
full 16-bit `ror` rotation) to repeat identically across identical enemies in
the same round (`#585`, e.g., formation 129 `LASRCANNON` hitting 77×4).

`RoundRng::advance_action` (`rust/psiv-core/src/battle/rng.rs`) steps
`UpdateRNGSeed` (`Lcg41::step`) once and increments the local frame term by 1
between consecutive queued actions inside `Runtime::battle_round`. This breaks
the artificial same-frame rotation lock without altering single-action formulas,
single-frame `Rng2`, or captured `SliceRolls` replays. Exact per-beat elapsed
VInt counts remain an approximation until round resolution is interleaved with
frame-by-frame beat playback.

## 2026-11-15 — Normal-opening upload timing approximation

**DELIBERATE DEVIATION — generalized upload holds and first-upload visibility.**
The counted opening sequence follows `loc_52D6`, `loc_52C2`, `loc_5366`,
`loc_5380`, `EnemyGroup_ShowNames` and `Battle_OpenMainOptions`; the
[opening measurements](../battle/BATTLE_COMMAND_UI.md#the-battle-opening)
cover only tape 45's lone Chaz in event battle 7 and tape 07's
Alys/Chaz/Hahn encounter. They do not establish a party-size law for upload
cost, or scanout for other art. The runtime currently extends those two
observations to every normal-priority battle as follows:

| Battle fighters | Initial held frames | Options held frames | First-upload enemy-name width |
| --- | --- | --- | --- |
| 1 | 1 | 0 | 2 cells, with scanlines 0, 1 and 8 clipped |
| 2 | 1 | 0 | 2 cells, with the same scanlines clipped |
| 3 | 1 | 1 | hidden until the next visible frame |
| 4 | 1 | 1 | hidden until the next visible frame |
| 5 | 1 | 2 | hidden until the next visible frame |

The options hold is integer `(fighters - 1) / 2`. These are battle fighters,
not the field roster: a mounted battle has one machine fighter, uses the
one-fighter row and targets the nine-cell mounted options strip
(`loc_13AA`, `ps4.asm:2027`). Its two-cell growth takes one
more counted call than the eight-cell walking strip: fifteen counted calls
after the roll instead of fourteen. Every roster
of the same size uses the same row, regardless of character art, formation,
event/encounter/debug entry or equipment. Thus two-, four- and five-member
parties, other one- or three-member rosters, and every mounted battle are
**unmeasured approximations**, including their initial hold, options hold,
first-name visibility and clipped scanlines. The two measured rosters pin
only their own observations, not those broader classes.

The port has no VDP transfer/scanout scheduler to derive these costs from
actual art uploads. On unmeasured openings, the options may become visible
earlier or later, the first name may appear on the wrong frame or scanlines,
and the seed and idle-overlay phase relative to video may consequently differ.
Held frames themselves run neither a counted RNG step nor an enemy-overlay
update. This is a bounded presentation approximation, not evidence that
cartridge upload costs depend only on fighter count.

The normal opening work ([#680](https://github.com/TusanHomichi/PSIV/issues/680))
added the clock in [#705](https://github.com/TusanHomichi/PSIV/pull/705)
and refreshed the resume record in
[#734](https://github.com/TusanHomichi/PSIV/pull/734). For signed priorities
([#708](https://github.com/TusanHomichi/PSIV/issues/708)), the US measurements
in [#724](https://github.com/TusanHomichi/PSIV/pull/724) informed the
preemptive opening in [#731](https://github.com/TusanHomichi/PSIV/pull/731).

## Preemptive opening implementation limits

**DELIBERATE DEVIATION — unmeasured uploads outside the tape-07 fixture.**
The preemptive state follows the measured US transient and options routines,
using the default message delay `$24`. The supported three-member Academy
Basement fixture is measured; other formations, rosters, message delays,
events and mounted battles are not. The runtime reuses the normal opening's
party-size upload policy above for those cases, including its one initial
hold, `(fighters - 1) / 2` options holds and first-name visibility. A mounted
nine-cell strip adds one counted growth call. The preemptive transient uses
the measured on-foot rectangle for all rosters. Without a VDP transfer model,
these extensions can differ in count/seed phase, visible upload boundary or
placement. They do not establish new retail measurements or alter first-round
actor eligibility. In `opening.rs`, `Priority::Ambush` now uses the measured
11-VInt ambush opening dispatch timing (`#722`, verified in `#723`); offset 11
submits the enemy-only round through core's upfront round resolver rather than
stopping after the 13 `$54CC..$56D8` queue draws, matching the upfront
resolution deviation above.

## Signed-priority instruction and window basis

Fresh isolated US captures verify both signs of `Battle_Priority`; their
fixture assumptions, observed schedule, count/seed table and visual limits
are owned by [battle measurements](../battle/BATTLE_MEASUREMENTS.md#signed-priority-opening-fixtures).
These measurements supply the cartridge basis for
[#708](https://github.com/TusanHomichi/PSIV/issues/708), independently of the
ordinary-options opening in [#705](https://github.com/TusanHomichi/PSIV/pull/705).
They do not change first-round rules; the [runtime opening](../battle/BATTLE_COMMAND_UI.md#preemptive-opening) consumes the preemptive measurement.

`rust/psiv-oracle/src/priority_openings/measurement.rs` verifies full-ROM identity and SHA-256 windows
at `$00B62A..$00B6A1`, `$0052C2..$005365`, `$0048F6..$0049AB`,
`$000FBE..$001027`, `$001228..$00127B`, `$005380..$0053E1`,
`$0054CC..$0056EF` and `$04236C..$0423AF`. Only offsets, lengths and hashes
are committed; the original bytes remain local. These windows were inspected
against the US image as well as the reference symbols (`ps4.asm:6709-6760`,
`:7545-7597`, `:7739-7944`, `:17436-17470`, `:86066-86102`).

The signed test is `$530E`; zero branches at `$5312`, negative at `$5314`.
Positive clears `Battle_Routine` at `$5316` and writes routine 2 `$21` at
`$531C`. `Battle_SurpriseAttack` begins at `$48F6`, initializes once using
bit 7 of routine 2, copies `$EE66` into timer `$EE46` at `$492E`, and grows
the 18-tile transient via `$4918` / `Battle_CreateWindow` (`$FBE`).
The final growth pass skips the caller's RTS and executes `$491E`, selecting
routine 2 `$22`. `Battle_SurpriseAttackMsg` (`$4974`) decrements the timer;
negative values start closure at `$497A` via `Battle_DestroyWindow` (`$FF8`).
The final close likewise skips RTS, reaching `$499C`: routine 6, routine 2
zero. `$5380` then opens ordinary options; `$123C` completes their growth,
and `$1246` is their first input poll. The video callback observes the plane
updates after their RAM-side passes, as the measurements distinguish.

Negative `$5326..$5358` sets enemy fighter routines to 2, party routines to
4 and three name routines to 5, then writes **continuation** `$E` at
`$FFFF4102` (`$5350`). `Battle_Routine` itself stays 2: the timer at
`$FFFF4104`, initialized to 8, must pass through -1 at `$52C2..$52CA` before
routine `$E` runs. The older shorthand that it immediately writes battle
routine `$E` conflated those two cells. `Battle_OrderTurns` (`$54CC`) takes `$550A`'s enemy-only scan, makes its nine
agility and four target draws, writes routine `$10`, clears priority, and
returns at `$56D8`. There is no ambush narration window on this path. The
runtime opening (`rust/psiv-runtime/src/session/battle/opening.rs`,
[ambush opening](../battle/BATTLE_COMMAND_UI.md#ambush-opening)) consumes this
measured 11-VInt schedule (`#722`).

## 2026-10-03 — Rounds that open no party command window

`loc_52D6` (`reference/ps4disasm/ps4.asm:7560-7591`) tests
`Battle_Priority` before `Battle_MainOptions`: zero enters the ordinary
path, positive priority sets `Battle_Routine_2 = $21` before allowing party
commands, and negative priority jumps to `loc_5326`, schedules continuation
`$E` after the timer, and returns without opening the options. `Battle_ProcessCOMD`
(`ps4.asm:7636-7660`) independently branches on negative priority to
`loc_5420`, which clears routine 2 and enters order routine `$E`.
`Battle_OrderTurns` (`ps4.asm:7739-7751`) queues only enemy slots in that
case and clears priority after the round (`:7938-7944`). Thus a preemptive
round still shows commands; an ambush round shows none. Failed RUN writes
negative priority inside the already-submitted RUN round
(`Battle_RunFailMsg`, `ps4.asm:6673-6699`); it is not another Session menu
gate.

For a later ordinary round, `loc_5380` (`ps4.asm:7580-7630`) opens main
options if at least one occupied party slot lacks `$44` (dead or android
dead); it does **not** require an actor who can currently act. After the
player chooses COMD, `Battle_ProcessCOMD` skips each slot whose status has
any `$6E` bit (paralysis, dead, either sleep bit, android dead) and goes
straight to order routine `$E` if the scan finds none. The native Session
therefore submits the all-Defend default on that COMD press, with no extra
"NO ORDERS" page. The runtime's read-only `Battle::pending_priority()`
gate supplies the ambush decision; `CommandsMenu::no_actor_orders()` supplies
the exhausted `$6E` scan. Neither changes core turn order, item spending,
or RNG draws.

The new connected-pad Zio regression starts event battle 6 from a saved
pre-trigger position, observes `Priority::Ambush`, no command surface or
Psycho Wand use during the enemy-only Magic Barrier round, and the ordinary
top menu with the wand still held afterward. The existing Academy Basement
pad battle remains the normal-menu negative control; the empty-actor command
test pins the `$6E` path. These are headless Session state/input observations, **not**
an oracle event-battle parity fixture. Zio's phase/ability model likewise
has no event-battle oracle fixture.

## 2026-09-12 — VISION and opening character skills

**RETAIL CARTRIDGE BUG 13 — VISION reads the caster's name.** The verified
US skill record 47 at `$2A9E98` uses stat selector zero and effect `$26`.
`Effect_SetupSkillParams` resolves zero through `AbilityStatsOffs` to stats
offset zero, then reads one byte there. `AbilityEffect_DexterityUp` adds
that byte to each eligible target's modified dexterity. Hahn's initial
encoded `H` is `$08`, so normal Vision adds 8, independently of his level
or mental stat. It replaces the previous dexterity buff.

Fresh oracle RAM probes on 2026-09-12 verified this on the US retail ROM.
Starting from tape 07's battle idle at frame 25000, a patched command round
has Alys and Chaz defend while Hahn uses Vision. At frame 26000, Chaz/Alys/
Hahn dexterity is `13/21/13`, up from `5/13/5`; Hahn's uses fall from 5 to 4.
Repeating with only Hahn's first name byte patched to `$1A` changes the
results to `31/39/31`, a +26 buff. These are controlled RAM-patched oracle
fixtures, not natural menu-input captures.

The native fix gives Vision a constant +8 when its stat selector is zero.
A mod that supplies another supported stat selector uses that stat instead.
This follows the policy in
[Deliberate fixes to retail battle bugs](README.md#deliberate-fixes-to-retail-battle-bugs); the original JSON remains unchanged.

**RETAIL FINDINGS — VORTEX and EARTH.** A second patched command round uses
Vortex on enemy 6, Earth on enemy 7, and Vision on the party. Enemy 6's HP is
raised to 512 to expose separate hits. It drops once to 452 at frame 25181.
Enemy 7 gains status `$08` at frame 25284 while retaining agility 6; both
before and after, its HP is 25. Final remaining uses are Earth 2, Vortex 4,
Vision 4. Vortex's three projectile sprites culminate in one damage
application; Earth's successful object timer sets sleep without the generic
sleep object's agility reduction. `Battle_RestoreStatsAtTurnEnd` rolls once
per occupied sleeping fighter, wakes on odd, restores modified agility, then
clears enemy paralysis without a roll.

**PORT BUG — alphabetical resistance census.** `rust/psiv-pack/src/battle/mod.rs`
emits `enemies.properties` as sorted names. The Rust bridge incorrectly used
that census as element-id order for both enemies and newly seated characters.
For example, Earth (element 11, psychic) read the mechanical immunity at
alphabetical slot 11, so ZoranBult could never be put to sleep. The bridge
now places named values in `ELEMENT_NAMES` cartridge order, validates the
complete name set, and checks all 153 enemy and eleven initialized character
records. This is a port repair, not a cartridge bug or a pack format change.

## 2026-09-12 — Battle items and Fission

**RETAIL FINDING — revival details.** Moon-Dew restores a dead human to
one-quarter maximum HP and preserves technique seal. A controlled US-ROM
command probe changes Hahn from HP 0/status `$1D` to HP 5/status `$90` at
maximum HP 21: seal plus a transient sprite flag. Sol-Dew on a living human
restores HP without curing ailments. Repair-Kit is disposable type 8,
although several equipment activations reuse other item-effect dispatchers.
All 160 item activation headers and disposal types were verified against
the ROM.

**PORT BUG — dormant Igglanova neighbors.** `EnemyInit_Igglanova`
(`ps4.asm:18275`) destroys the adjacent fighter objects without clearing
their cached stats. The old port counted and rendered those full-HP records
as already present. A fresh, input-only retail Academy replay confirms the
boss is initially alone (frame 40650), then grows right/left Xanafalgues
(frames 41200/41850).

**RETAIL FINDING — Fission uses cached neighbor identity.**
`EnemyAI_EmptySpace` (`ps4.asm:23524`) uses one random parity draw only when
both sides are empty. `BattleObj_IgglanovaFission` / `loc_14CBE` restores
the chosen slot through `Battle_FillEnemyStats`, retaining its cached enemy
ID. In Guilgenova's formation this restores Gicefalgue, despite the nominal
Fission2 target byte. A replacement begins with status bit 7; the turn
executor's `$EE` mask (`loc_5772`) prevents a newly revived fighter from
acting on an old queued turn. The native engine uses an active-slot state
and same-round revival events, without leaking the transient bit into saves.

## 2026-09-12 — Battle rewards across a connected Academy route

**PORT BUG — displayed meseta never reached the purse.**
`Battle_VictoryMessage` (`ps4.asm:4796..4806`, retail `$30E6` region)
adds the zero-extended 16-bit `$FFFF41D0` pool to `Current_Money` and
caps the result at 9,999,999. The native battle emitted that pool, and Godot
displayed it, but the runtime only absorbed stats and awarded experience.
The consumed battle now pays its pool on confirmed victory, including
vehicle battles; escaping with accumulated kills pays none. Runtime tests
cover the cap, save/reload, and duplicate result-close calls. The connected
START-to-Motavia development route now retains all 86 meseta from its four
battles, ending with 986 after Hahn's 100 and the principal's 300.

**PORT BUG — camp healing used a fixed midpoint and battle-like masks.**
The verified ROM contains `HealingEffectData` at `$67FA4` with exact bytes
`120f0000130e8000140d8000150088001600000017000000180f0000`.
`CalcHealingValue` (`$67FC0`) draws from UpdateRNGSeed, rejects repeats of
the previous masked value (initial zero), and accepts sixteen values.
`ItemUsed_AllAlliesLoop` calls it before inspecting a slot, including the
first empty slot; that empty slot then ends the loop.
Field masks therefore differ from combat: Moon Dew and Sol Dew clear all
status on eligible humans; ordinary healing masks with `0F`. Repair Kit's
explicit ID branch allows only Demi/Wren, while other restorative items
reject androids. Native camp now follows those rules. `Win_ItemUseCharListMain`
also calls `ReorderInventory` after clearing a used slot; the port had left
the hole as if this were a battle command.

## Native battle return and field ability recovery (2026-09-12)

`GameMode_LoadFieldMap` (`ps4.asm:107505`) retains field-object RAM when
`Map_Load_Flags` bit 0 is set, skips `LoadMapObjects` initialization
(`110924`), and still invokes `MapDataManager` (`107597`). Native battle
return now preserves the live cast while applying that map-data walk. The
Academy flag-$0B boss and invisible-block despawns were verified in Godot.

Field TECH/SKILL follow `loc_5FF98`, `Win_LoadTechList`, `SubtractTP`,
`Win_TechUsedMsg`, `loc_61AD4`, `loc_620D2`, and `GetItemTechSkillEffect`.
The field death test is bit 2, distinct from battle's combined death mask.
Both group recovery loops calculate before checking the first `$FF` party
slot, then return immediately. Skills read their selected modified stat;
RECOVER uses strength, MEDICE/MIRACLE mental, MEDIC PW strength. The latter
heals and revives humans, including living targets, while skipping androids.
All 17 field-usable records were compared to local retail ROM bytes.
[Field travel](../field/TRAVEL.md) covers the two teleport techniques.

## The second hit pass of Alys's and Kyra's attack (2026-09-24)

`loc_B6A2` (`ps4.asm:17492`, `$00B6A2`) fills `Fighters_Hit_Flags`
(`ps4.constants.asm:2019`), and a plain Attack runs it **twice** for two of the
eleven party members. The cartridge's damage stage reads that array, so the
second pass is the one that decides: this note records the attacker set, the
order, and what the port changed.

The attacker set is the character, not the weapon. `Character_Attack`
(`ps4.asm:12996`) is fighter routine 6 — the Attack command — and runs its pass
at `ps4.asm:13018`. It then dispatches `Character_AttackActionOffs`
(`ps4.asm:13056-13068`) by `fighter_id - 1`
(`ps4.asm:13044-13050`): entry 2 (`CharAttack_AlysKyra`) and entry 10 (the same
routine) are Alys and Kyra, `Character_Stats` indices 1 and 9; the other nine
entries are one per character and none of them calls `loc_B6A2`.
`CharAttack_AlysKyra` (`ps4.asm:13958`) writes `$FFFF` to
`Current_Target_Index` and dispatches `AlysKyraAttackRoutines[action_routine]`
(`ps4.asm:13968-13972`), whose step 0 is `AlysKyraAttack_Init` (`ps4.asm:13975`)
— first instruction `jsr loc_B6A2(pc)` at `ps4.asm:13976`. It runs in the same
frame as the first pass: `Character_Attack` falls straight through to its
action dispatch, which is why tape 07 shows all four of her swing's hit rolls at
f29489.

What the second pass does, instruction for instruction. `loc_B6A2` presets all
nine flags to `$FF` (`ps4.asm:17493-17498`), so the first pass is overwritten
wholesale, not merged; then, for each slot in its window, a slot that is empty
or carries `StatusDead_Mask`/`StatusAndroidDead_Mask` is written `$FF` with no
roll (`loc_B704`, `ps4.asm:17528-17530`) and every other slot gets one `loc_B716` roll
(`ps4.asm:17536-17554`): the actor's `dexterity_battle` against the target's
`agility_battle`, scale 2, miss ≤ 8, crit > `$74`. It is the same computation,
the same one roll per living target, and it runs for **every** Alys/Kyra attack,
single-target weapon or not. One difference from the first pass is worth naming:
`smi ($FFFFEE49).w` (`ps4.asm:17502`) records whether the window came from a
negative `Current_Target_Index`, and `CharAttack_AlysKyra` has just made it
negative, so a critical rolled in the second pass is demoted to a normal hit
(`loc_B754`, `ps4.asm:17555-17557`) — and the window is the actor's four enemy
slots (`ps4.asm:17504-17511`), not the chosen target.

The damage stage is what makes the second pass matter. `Fighter_TakeDamage`
(`ps4.asm:3564`) gates on the slot's own flag byte (`bmi` ⇒ no damage,
`ps4.asm:3569-3571`), and the flags it reads are the second pass's; Alys's and
Kyra's damage trigger is the slasher props their animation throws
(`AlysKyraAttack_ThrowSlasher`, `ps4.asm:14008-14046`, spawns
`BattleObj_SlasherTrace`/`SlasherAttack1` for each set bit of `$31(a4)`), whose
landing object reaches `BattleObj_CloseRangeDamageMain` (`ps4.asm:70832`) and
writes routine `$C` to all four enemy slots (`ps4.asm:70841-70845`).

Why the port draws the second pass over *its own* target list, and what that
leaves out. Every weapon Alys or Kyra can equip is item type 2 — the one-handed
multi-target class (`Battle_AttackCommand`'s type test, `ps4.asm:2244-2248`;
`runtime-pack/battle/equipment.json` lists seven type-2 weapon records and all
seven are Alys/Kyra-only, `usable_by_mask` `0x0202`) — and `loc_168C`
(`ps4.asm:2293-2301`) stores `$FFFF` as the command's target for those, which
`loc_57C4` (`ps4.asm:8045-8053`) copies into `Current_Target_Index` at turn
setup. Both passes therefore always cover every living enemy, which is exactly
what the port's `Reach::All` produces for the same weapons. A single-target
weapon in either hand is unreachable in retail (no equip mask grants one, and
the type-2 test in `AlysKyraAttack_Init` picks the animation frames,
`ps4.asm:13986-14002`), and in that unreachable state the cartridge would roll
the second pass over all four enemy slots while the props that trigger damage
are skipped — so the port's modelled
target list is the same set in every reachable case, and its one-target
behaviour is a documented model, not a claimed match.

Every other `loc_B6A2` caller runs it once, and none of them is reachable from
Alys's or Kyra's Attack:

- **`Character_Attack`** (`ps4.asm:13018`) — every party member's Attack, and
  the first pass above. **`AlysKyraAttack_Init`** (`ps4.asm:13976`) — the second
  pass, Alys and Kyra only.
- **`loc_9848`** (`ps4.asm:14964`) — the shared "hit pass, then routine 5 on the
  window's slots" step of the character ability chains: `Character_TechActionOffs`
  step 5 (`ps4.asm:14178`) for every technique a party member casts, and the
  skill, item and combo tables `loc_9BF0` (`ps4.asm:15264`),
  `loc_A796` (`ps4.asm:16168`), `loc_AC02` (`ps4.asm:16536`),
  `loc_AFE4` (`ps4.asm:16837`) and `loc_B1FA` (`ps4.asm:17032`). Those commands
  are fighter routines `$A`/`$B`/`$10`/`$11` (`ps4.asm:1043-1050`), so
  `Character_Attack` never runs for them and the one pass is the only pass.
- **Skill and item prop objects**: `loc_9EE0` (`ps4.asm:15475`, reached by
  `SkillObj_Crosscut`, `SkillObj_Rayblade` and `SkillObj_Airslash`),
  `SkillObj_DblSlash` (`ps4.asm:15484`), `loc_9FAC` (`ps4.asm:15527`),
  `loc_A002` (`ps4.asm:15554`), `loc_A012` (`ps4.asm:15569`,
  `SkillObj_Vortex`), `SkillObj_Astral` (`ps4.asm:15575`),
  `SkillObj_Disrupt` (`ps4.asm:15593`), `loc_A95C` (`ps4.asm:16328`),
  `loc_AD3C` (`ps4.asm:16615`)/`loc_AD5C` (`ps4.asm:16627`), `loc_AE4E`
  (`ps4.asm:16712`), `loc_AF00` (`ps4.asm:16763`), `loc_B16A`
  (`ps4.asm:16980`), `loc_B2DE` (`ps4.asm:17103`) — one pass each, driven by the
  caster's skill or item object, never by the Attack command.
- **`loc_38BE4`** (`ps4.asm:73727`) — step 4 of `BattleObj_Gra`'s table
  `loc_38B0E` (`ps4.asm:73656`), the Gra technique's own object.
- **`loc_D09E`** (`ps4.asm:19200-19201`) — the tail of `Enemy_Attack`
  (`ps4.asm:19138`), every enemy's plain attack: one pass, and no enemy is a
  party character.

Native. `action.rs` keeps `roll_hits` as one pass and adds
`takes_second_hit_pass(roster, actor)` plus `SECOND_HIT_PASS_CHARACTERS`
(`Character_Stats` indices 1 and 9), keyed on the roster's own
`Fighter::character` — the identity the caller already seats. `resolve_attack`
draws the first pass, then the second when the rule says so, and uses the last;
both come before any damage draw.

Tests and evidence. Core: `action_second_pass_tests.rs` (registered from
`action.rs` with `#[path]`) holds seven tests —
`the_second_pass_is_alys_and_kyra_only` (the rule for Alys, Chaz, Hahn and an
enemy, plus Kyra seated from `party_fixtures::records()[9]` on a real round:
36 draws), `a_two_target_alys_swing_draws_the_pass_twice` (36 draws: 4 hit + 32
damage, and both targets resolve from the *second* pass's rolls),
`a_one_target_alys_swing_draws_the_pass_twice` (18 draws, the port's own
`Reach::Single`), `a_missed_first_pass_lands_on_the_second`,
`a_landed_first_pass_misses_on_the_second` (2 draws, no damage),
`a_dead_slot_costs_neither_pass_a_roll` and
`an_unlisted_attacker_draws_one_pass` (Chaz and an enemy: 17 draws each).
`action.rs`'s own roster helper now seats each record under its own
`Character_Stats` index, which is what makes Alys's swings in those tests the
cartridge's 36-call shape. `engine_tests_replay.rs` counts both passes as
modelled: Alys's swing's 36 calls, and on the verbatim stream the ledger's first
divergence moves from f29489 to f29789 (the `$FFFFEEA8` ability re-roll).
(Correction, later on 2026-09-24: the `$FFFFEEA8` re-roll closed that divergence as well, so
both tapes 07 and 09 now replay on the verbatim stream; see
[`BATTLE_ORACLE_REPLAY.md`](../oracle/BATTLE_ORACLE_REPLAY.md).)
`docs/oracle/BATTLE_ORACLE_REPLAY.md` carries the updated tables.

Negative control. Removing the second pass (keeping the first pass's verdicts
for every attacker) fails ten tests: both replay tests — the verbatim stream's
first divergence returns to f29489 (`Normal, Some(11)` where the log has 10) and
`tape07s_actions_match...` reports the same one against `None` — six of the
seven new core tests, each on its count
(`a_two_target_alys_swing_draws_the_pass_twice` 2 against 36,
`a_one_target_alys_swing_draws_the_pass_twice` 17 against 18,
`the_second_pass_is_alys_and_kyra_only` 34 against 36,
`a_missed_first_pass_lands_on_the_second` 1 against 18,
`a_landed_first_pass_misses_on_the_second` 17 against 2,
`a_dead_slot_costs_neither_pass_a_roll` 17 against 18), and the two `action.rs`
tests that ride the same shape (`a_multi_target_swing_rolls_both_hit_passes_then_damages_each`
34 against 36, `a_multi_target_swing_can_never_crit`). The seventh,
`an_unlisted_attacker_draws_one_pass`, passes in both states — that is what it is
for. Restoring the pass gives 456 passed, 0 failed, 1 ignored.

## The vehicle's own attack: command 6, three hit passes (2026-09-24)

A vehicle's Attack is **not** `Character_Attack`. The Attack command is command
index 1, and `loc_5B8E` (`ps4.asm:8410-8416`) turns a command index into a
fighter routine through its own seven-entry table (`loc_5BD4`,
`ps4.asm:8430`): `$06, $0A, $0B, $10, $0F, $12, $13` for indices 1..7, i.e.
`Character_Attack`, `Character_DoTech`, `Character_DoSkill`,
`Character_DoItem`, `Character_Defend`, `loc_AF9C` and `loc_B1D4` —
`BattleCharacterRoutinePtrs` entries 6, $A, $B, $10, $F, $12 and $13
(`ps4.asm:1039-1052`). The vehicle menu writes **command 6** for its first
option: `Battle_VehMainOptions` (`ps4.asm:2036-2049`) sends option 0 to
`loc_684A` (`ps4.asm:9852-9878`), whose tail stores `#6` and then
`($FFFFF43D).w` — the vehicle index — in `Battle_Command_Data`. So a vehicle's
Attack is `loc_AF9C` (`ps4.asm:16810`), and the weapon check in
`Character_Attack` (`ps4.asm:13002-13019`) never runs for it.

`Character_AttackActionOffs` (`ps4.asm:13056-13068`) is not reached either, and
its index would be out of range if it were: `loc_78EE` (`ps4.asm:11408-11414`)
seats the vehicle's `fighter_id` as `Vehicle_Index + $B` — `$0C`, `$0D` or
`$0E` — and the dispatch at `ps4.asm:13044-13050` indexes the table by
`fighter_id - 1`, i.e. `$0B`..`$0D` against a table of eleven characters.
Command 7, the menu's second option (`Battle_VehOpenSkills`/`Battle_VehSkills`,
`ps4.asm:7386-7460` and `loc_68C0`, `ps4.asm:9889-9904`), is `loc_B1D4` — the
vehicle skill path the port already models in `battle/vehicle_skill.rs`.

**The vehicle record has no equipment, and the attack never reads it.**
`loc_77AE` (`ps4.asm:11295-11404`) is what builds `Vehicle_Stats` (`$FFFF4700`)
from `VehicleData` (`ps4.asm:321152-321174`), 32 bytes per record
(`lsl.w #5, d3`): the `curr_hp`/`max_hp` word (`$02E4`, `$03C0` and `$02A8` for
the Land Rover, Ice Digger and Hydrofoil), strength / mental / agility /
dexterity, one byte each written to the stat, its `_mod` and its `_battle`
copy; attack / defence / magic defence as `atk_pow+1`, `dfs_pow+1` and
`magic_dfs+1` — the **low byte** of each word, the record holding one byte per
stat (`$C8`/`$50`/`$32` for the Land Rover = 200/80/50) — the fourteen element
property bytes, written to both halves of each word, and the skill mask and
eight use counts. It writes **nothing** at `$4C`/`$4D`: `right_hand` and
`left_hand` sit immediately past the record's element block, and the vehicle
build leaves them at whatever the RAM held. `Battle_GetItemType` is never
called on the vehicle, and the element a vehicle's attack uses comes from the
*target* — see `loc_280A` below. The port's `vehicle::battle_member` leaving
`equipment` zero is therefore not what made its swing skip; routing it through
`Character_Attack` was.

**The swing draws three `loc_B6A2` passes, and the third decides.**
`loc_AF9C` (`ps4.asm:16810-16814`) stores the command's low byte, the vehicle
index, in the actor's `ability` (`$24`), and runs the ten-state machine
`loc_AFE4` (`ps4.asm:16831-16841`). The frames that call `loc_B6A2`:

* **state 4** — `loc_B14C` (`ps4.asm:16957`) dispatches on the same index
  through `loc_B15C` (`ps4.asm:16964-16967`): `1` → `loc_B166`
  (`ps4.asm:16973`), `2` → `loc_B17E`, `3` → `loc_B184`. Each loads the
  vehicle's attack object (`$644` `BattleObj_LandRoverAtk`, `$648`
  `BattleObj_IceDiggerAtk`, `$64C` `BattleObj_HydrofoilAtk`, table
  `ps4.asm:74660-74662`) with the vehicle as its parent, and then `jmp
  loc_B6A2`.
* **state 5** — `loc_9848` (`ps4.asm:14964-14965`): `jsr loc_B6A2`, then
  routine 5 on the target window.
* **state 5 again** — the object's own first state hands the vehicle back:
  `move.w #5, $32(a0)` (`ps4.asm:82975`, `83048`, `83109`) once its wind-up has
  run (12 frames for the Land Rover and the Hydrofoil, none for the Ice Digger),
  so `loc_9848` runs a third time.

`loc_B6A2` blanks all nine `Fighters_Hit_Flags` before every pass
(`ps4.asm:17493-17496`), so each pass overwrites the last one's verdicts and
the **third** pass is what the damage stage finds. The object's second state
then sets the vehicle's `action_routine` to 7 (`ps4.asm:82986` and its two
siblings), and state 7 `loc_B1A6` (`ps4.asm:16999-17008`) writes routine `$C`
— `Fighter_TakeDamage` — to the target, which is the frame `loc_266C` runs
`Battle_CalculateDamage`. The command's own check is what keeps the rolls:
`loc_B6D4` routes command 6 to the rolling path *before* the `tst.w $24(a4)`
that would have turned the nonzero ability into a free hit
(`ps4.asm:17513-17516`), and `loc_B716` (`ps4.asm:17536-17554`) rolls the
actor's `dexterity_battle` against the target's `agility_battle` with the
physical constants, exactly as it does for a character.

**The damage is the ability arm, at element 2, from the target's own
properties.** `Figher_DamageCheckActor` (`ps4.asm:3737-3749`) reaches
`Character_DamageEnemy` (`ps4.asm:3910`), whose `bne.w loc_27D4`
(`ps4.asm:3917-3918`) is taken because `ability` is nonzero. `loc_27D4`
(`ps4.asm:3988-3998`) reads `Current_Command`'s index, subtracts two and
indexes the table at `loc_27FC` (`ps4.asm:4004-4010`); command 6 selects its
fifth entry, `loc_280A` (`ps4.asm:4016-4018`), whose whole body is
`moveq #0, d3 / move.b $32(a1), d3 / bra.s loc_27A4`. `a1` is the **target's**
stats and `$32` is the second `element_props` word — `element_factor(2)`,
energy. `loc_27A4` (`ps4.asm:3963-3969`) then supplies `atk_pow_battle` of the
actor, `dfs_pow_battle` of the target and `(atk & $FF) >> 2` when the slot's
flag is `$01` — `moveq #0, d4 / move.b d1, d4` (`ps4.asm:3970`) drops the power's
high byte, `lsr.w #2, d4` (`3971`) quarters what is left — and jumps to
`loc_266C`, the same damage and the same sixteen draws as every other path.

One target, and no critical demotion. `loc_B6A2` takes its four-enemy window
only when `Current_Target_Index` is negative (`smi ($FFFFEE49).w`,
`ps4.asm:17502-17511`), and a vehicle's command always carries a target index:
`loc_1152` (`ps4.asm:1824-1844`) writes the first present enemy slot's index —
the first enemy's word 0 is 8 (`moveq #8, d1` at `ps4.asm:11448`,
`_move.w d1, 0(a1)` at `11456`), so its index is 6 — and
`Battle_PickTargetEnemy` writes the cursor's when the player chose one. So one
roll per pass, one target, `$FFFFEE49` zero, and a critical stays a critical.
The `move.b d1, d4` before `lsr.w #2` truncates the bonus to the attack's low
byte — `action::critical_bonus(attack)` is `(attack & 0x00FF) >> 2`
(`rust/psiv-core/src/battle/action.rs`), the one expression both other damage
paths call: the party's own `loc_27A4` (`ps4.asm:3970-3971`) and
`Enemy_DamageCharacter` (`ps4.asm:3789-3790`). Every vehicle's attack is at most
`$FF`, so the truncation is invisible here.

**What the capture pins.** The forced `$53` Desrt Leach capture
([`BATTLE_ORACLE_FORCED.md`](../oracle/BATTLE_ORACLE_FORCED.md)) shows the vehicle
swinging on its turn in all six rounds, three hit-pass frames each
(f25059/f25060/f25072, f25209/f25210/f25222, …), and the rounds are what
separate the passes:

| round | first pass | second | third | log `hit` at the hit frame | log damage |
|---|---|---|---|---|---|
| 1 | normal (r 24) | normal (r 42) | normal (r 0) | `$00` | 165 |
| 2 | critical (r 63) | normal (r 2) | critical (r 60) | `$01` | 234 |
| 3 | **critical (r 61)** | normal (r 1) | **normal (r 2)** | `$01` | **154** |
| 4 | normal (r 21) | normal (r 5) | normal (r 41) | `$00` | 184 |
| 5 | normal (r 14) | normal (r 20) | normal (r 21) | `$00` | 165 |
| 6 | **critical (r 58)** | normal (r 22) | **normal (r 6)** | `$01` | **189** |

Round 3 is the discriminating case in both directions. Its damage, 154, is the
normal hit's arithmetic — `((45+8)*200)>>6 + 200 = 365`, `365*2>>2 - 28 = 154`
— and a critical's would be 204 (`365 + 2*50 = 465`, `465*2>>2 - 28 = 204`), so
the flags the damage stage read were the *third* pass's. Its `hit` byte is
`$01`, the *first* pass's, because the fixture samples that byte at the
action's hit frame (`rust/psiv-oracle/src/fixture/observations/`'s `action_record`) and the
cartridge only overwrites it 12 and 24 frames later. Round 2 is the other
direction: pass 2 read normal and pass 3 critical, and the log's `$01` and 234
are the third pass's. The same arithmetic pins the vehicle's attack and element
against the Land Rover's own record row: with `dfs_pow_battle` 28 of the Desrt
Leach, round 1's 165 and round 2's 234 are satisfied by exactly three
`(attack, element)` pairs — (80, 5), (100, 4) and (200, 2) — and the record's
`$C8` attack byte with `loc_280A`'s element 2 is the only one the cartridge can
produce, which also shows the record's byte landed in `atk_pow_battle` with a
zero high byte.

Native. `rust/psiv-core/src/battle/vehicle_attack.rs` is the rule:
`is_vehicle_fighter` reads the roster's own `Fighter::character` for the
cartridge's `Vehicle_Index + $B` ids (`0x0C`, `0x0D`, `0x0E`),
`VEHICLE_HIT_PASSES` is 3, `VEHICLE_ATTACK_ELEMENT` is 2, and
`resolve_vehicle_attack` draws the three passes with `roll_hits` (single
target, `multi_target` false), keeps the last, and lands
`calculate_damage(attack, target's defence, target's element 2, atk >> 2 when
critical)` through `clamp_damage` — the same 1..=999 clamp. `resolve_attack`
dispatches to it for a vehicle fighter before its weapon check, which is the
only change to the party path. The profiles it reads are `vehicle.rs`'s
`VehicleProfile` rows, transcribed from `VehicleData` and unchanged.

Tests and evidence. Core: `battle/vehicle_attack_tests.rs` (registered from
`vehicle_attack.rs` with `#[path]`) holds thirteen tests. On the capture's own
draws: `the_land_rover_replays_the_captures_first_swing` (165, HP 875),
`the_land_rover_replays_the_captures_second_swing` (234, HP 806),
`the_logs_third_round_needs_the_last_passs_verdict` (154 and *not* 204) and
`only_the_third_passs_verdicts_survive` (round 2's first two rolls with the
third swapped: 184). On the shape: `the_swing_costs_three_passes_then_one_damage_run`
(three passes then sixteen draws, one `Attacked` for the cursor's target),
`every_vehicle_swings_with_its_own_attack_byte` (the Land Rover's 200 lands 84,
the Ice Digger's 250 lands 112, the Hydrofoil's 150 lands 56 on sixteen zero
draws), `the_cannon_is_energy_elemental_and_reads_the_target` (the Desrt
Leach's energy 2 lands 165, an immune 0 lands the 1-damage floor, a very weak 4
lands 359), `a_swing_reaches_the_cursor_or_the_first_living_enemy`,
`a_kill_is_reported_for_the_engine_to_award`,
`a_vehicle_round_swings_instead_of_skipping` (the engine's own round),
`the_vehicle_identity_is_loc_78ee_s_fighter_ids` and
`the_element_is_the_targets_second_property_word`. Negative control:
`an_unarmed_character_still_skips_its_turn` — Hahn with both hands empty is
still `TurnSkipped { reason: Unarmed }` with no roll.

Replay. `replay_fixtures/divergences.json` no longer carries an entry for
`forced_53_desrtleach`: the data-driven test replays the capture's six rounds
and all 285 rolls exactly, and the manifest is now **empty** — the worklist
this machinery existed to produce is closed. The fixture records each
swing's per-target `hit` byte at the swing's **decisive** (last) `loc_B6A2`
pass (`rust/psiv-oracle/src/fixture/observations/`, `pass_frame`), because
`loc_B6A2` presets every flag before each pass (`ps4.asm:17493-17498`) and the
vehicle's three passes arrive in different frames. The comparator therefore
checks every verdict strictly. (A first cut sampled the first hit frame and
relaxed the comparator for multi-frame swings; review replaced that with the
evidence fix, and pointing the sampler back at the first frame fails the strict
test on exactly rounds 3 and 6.)

The negative control for the vehicle rule is the old manifest entry's own
finding. With `resolve_attack`'s dispatch to `vehicle_attack` removed —
a vehicle back on `Character_Attack`'s weapon check — the data-driven test fails
exactly where the deleted entry said it would:
`forced_53_desrtleach: the port diverges at f25026 (round 1, no-swing): the log
has actor FighterId(1) resolving 1 target(s), the port no swing`. Restoring the
dispatch gives 1 passed, 0 failed.

### Correction, later on 2026-09-24: the pass count is per vehicle

The section above is the Land Rover's reading, and "three hit passes" is that
vehicle's count rather than every vehicle's. The second `--vehicle` capture
(the Ice Digger, same formation `$53` and the same draw) has **two** passes at
f25058/f25059 and lands its sixteen draws at f25075, 212 from its own 250 attack
byte; `../oracle/BATTLE_ORACLE_FORCED.md` §5.1 is that capture's write-up, and
`rust/psiv-core/src/battle/vehicle_attack.rs`'s `hit_passes` is the rule now —
two for `Vehicle_Index` 2, three for 1 and 3 — derived from the `$1C` timer each
vehicle's attack object is created with (`#$C` for `BattleObj_LandRoverAtk`
(`ps4.asm:82945`) and `BattleObj_HydrofoilAtk` (`83071`), `clr.w` for
`BattleObj_IceDiggerAtk` (`82996`)). Only a nonzero wind-up adds the pass: the
hand-back `move.w #5, $32(a0)` (`82975`, `83109`) lands thirteen countdown
frames later and re-enters state 5, while the Digger's zero timer expires in
the creation frame — before state 4's own `addq.w #1, $32(a4)`
(`ps4.asm:16961`) — so the write lands on the value `$32` is about to hold
anyway. Fighters run before battle objects inside a frame
(`Battle_UpdateFighters`, `ps4.asm:953`, then `Battle_RunObjects`, `956`),
which is what makes that ordering the cartridge's and not the port's.

Two things the section above still says in the old terms: the test it names as
`the_swing_costs_three_passes_then_one_damage_run` is now
`the_land_rovers_swing_costs_three_passes_then_one_damage_run` (`hit_passes(1)`
where the constant used to be), and `every_vehicle_swings_with_its_own_attack_byte`
now gives each vehicle its own pass count on the same sixteen zero draws. The
new tests are in `battle/vehicle_attack_passes_tests.rs`: the object table's
timers and counts, the per-vehicle draw count through the engine's own path, the
Digger's capture replayed to 212 and HP 828 on its own rolls, the Digger's
last-pass rule (a critical on pass 1 is discarded, one on pass 2 gives 274), and
the negative control — the pre-change uniform three-pass rule reproduced on the
Digger's own stream, 19 rolls and 214, which is exactly the entry
`replay_fixtures/divergences.json` carried until this correction. With the rule
in place that manifest is **empty** again and
`every_fixture_replays_as_recorded` passes; with `hit_passes` forced back to 3
it fails at `forced_53_icedigger`, f25026:
`the log has FighterId(6): hit flag 00, damage Some(212), the port Normal with
Some(214)`.

## The retarget scan: a swing whose commanded enemy has fallen (2026-09-25)

**RETAIL FINDING — a swing whose commanded enemy has fallen scans the enemy
slots for the largest HP deficit, and a tie costs one roll.** A party member's
swing is aimed by `Character_Command_Data` (`$FFFF410A`, four bytes per
character: index, id, target; `constants:2005-2011`). The round's turn pass
copies the entry's target cell into `Current_Target_Index`
(`ps4.asm:8050-8053`) and then runs `loc_5BDC` (`ps4.asm:8434-8443`), the
pre-swing command hook: it dispatches on the command index over `loc_5BF6`'s
table, and the attack arm `loc_5C04` (`ps4.asm:8454-8468`) reads the attacker's
weapon type and, when it is 4, writes `$FFFF` — the whole-side window — into
`Current_Target_Index` (`ps4.asm:8464`), returning `d1 = 1`. That return is what
makes the caller's `subq.w #1, d1 / cmpi.w #2, d1 / bls.w loc_5A98`
(`ps4.asm:8055-8057`) enter `loc_5A98` for an attack.

`loc_5A98` (`ps4.asm:8323-8344`) then checks the aim: a slot holding a fighter
whose `status & $C4` is clear keeps it and returns **without a roll**
(`ps4.asm:8330-8337`), and a negative aim has already widened the window
(`ps4.asm:8325-8327`). Anything else re-aims, and which loop does so depends on
the command: `loc_5AE6` sets `d4 = -1`, `d5 = d3 = 6` (`ps4.asm:8346-8348`) and
asks `loc_5C8A` (`ps4.asm:8504-8512`), which dispatches on the command **index**
out of `Current_Command` over `loc_5CA2`'s table (`ps4.asm:8514-8521`). Index 1
(attack) and index 6 (the vehicle's own attack; see the vehicle section above)
reach `loc_5CB0`'s `moveq #1, d0`, so those two run the loop at `loc_5B42`;
every other command — a technique, skill or item — runs the mirrored loop at
`loc_5AFA` with `d4 = $7000`, which keeps the **smallest** deficit.

`loc_5B42` (`ps4.asm:8381-8407`) walks slots 6-9 (`addq.w #1, d5 / cmpi.w #9, d5
/ ble.s`, `ps4.asm:8404-8407`), skipping a slot that holds no fighter
(`tst.w (a0)`, `ps4.asm:8384-8385`) or one whose `status & $44` is set
(`ps4.asm:8387-8389`). For each survivor it computes `max_hp - curr_hp`
(`move.w $10(a0), d0 / sub.w $E(a0), d0`, `ps4.asm:8390-8391`) and compares it
with the running best `d4`: a strictly larger deficit takes the slot
(`blt.s loc_5B7C`, `ps4.asm:8394`), a smaller one leaves it (`bgt.s loc_5B80`,
`ps4.asm:8393`), and an **equal** one draws `UpdateRNGSeed2`
(`ps4.asm:8395-8400`), keeping the later slot only when the draw's low bit is
set (`btst #0, d1`). `loc_5B88` writes the winner — slot 6 when nothing was
taken — into `Current_Target_Index` (`ps4.asm:8408-8409`), which `loc_B6A2`
then swings at.

Twelve Motavia formations were captured again with the `bcmd` RAM group
(`python3 -m oracle.sweep --only 0x02,0x04,0x05,0x07,0x08,0x0B,0x0C,0x17,0x18,
0x19,0x1B,0x1D --jobs 3`), and the
cells read the rule back:

- `formation_02` f25665 — Chaz, `cmd1_target` 6, `current_target` `0006`: the
  aim was kept, and his own swing is what killed slot 6 (`e1_hp` 65524 =
  -12, status `$04`). f25669 — Hahn, `cmd2_target` 6, `current_target`
  **`0008`**: slots 7/8/9 read 9/8/9 of 20, so the deficits are 11/**12**/11 and
  the scan takes the unique maximum. f25947 — Alys, `cmd0_target` `$FFFF`,
  `current_target` `$FFFF`: the whole-side window, left alone.
- `formation_07` f25542 and `formation_08` f25374 — both Hahn, both with the
  commanded 6 down and slots 7/8 level at the maximum deficit: 12 of 25 HP left
  in both (13 each) in `formation_07`, 13 of 25 (12 each) in `formation_08`,
  where slot 9 still holds 14 and is therefore the smaller candidate. Each frame
  holds **two** calls where a single-target swing rolls once, and the even draw
  keeps the earlier slot (`current_target` `0007` in both). `formation_08`'s
  round 1 is the 120-call round that a port which never scans draws 119 of.

**PORT BUG — `candidate_targets` fell back to the lowest living id.** It now
resolves a party-side single-target swing whose commanded enemy is no longer
standing with the scan and draws the tiebreak from the same `Rolls` stream the
cartridge does (`rust/psiv-core/src/battle/action.rs`'s `retarget_scan`). The
command is what makes that reachable: the replay's `orders`
(`rust/psiv-core/src/battle/replay/build.rs`) reads each round's `commands` and
maps a target cell to `Command::AttackTarget`, while `-1` and an absent cell
both stay `Command::Attack` — the port's own default cursor, which names the
first living enemy and is kept by the same early return. A capture with no
`bcmd` group (every fixture except the twelve) therefore replays as it did. The
native game's own path was already right: the command menu's enemy picker
returns `Command::AttackTarget` for the chosen slot
(`rust/psiv-runtime/src/session/battle/menu/`), so a played battle re-aims exactly
where the cartridge does.

Unit tests in `rust/psiv-core/src/battle/action_retarget_tests.rs`: a kept aim
costs no draw; a unique maximum costs none either; a tie costs exactly one, an
even draw keeping the earlier slot and an odd one taking the later; a tie below
the maximum draws nothing; a third slot equal to the maximum draws again; an
empty enemy side leaves the caller's own "no target" outcome; and an enemy
attacker keeps the port's first-survivor fallback, because the character-target
arm is `take_turn`'s weighted `loc_56F0` draw and not this scan.

## The mirror loop: a technique, skill or item whose enemy has fallen (2026-09-25)

**RETAIL FINDING — `loc_5A98` has a second loop, and it keeps the *smallest*
HP deficit.** The routine the section above transcribes ends in `loc_5AE6`
(`ps4.asm:8345-8352`), which is reached only for a command whose aim is an
**enemy** slot (`cmpi.w #5, d1 / bgt.s loc_5AE6`, `ps4.asm:8339-8340`). Which of
its two loops then runs is the command's own kind out of `loc_5C8A`
(`ps4.asm:8504-8512`) over `loc_5CA2`'s table (`ps4.asm:8514-8521`):

* a swing (kind 1) and the vehicle's own attack (kind 6) reach `loc_5CB0`'s
  `moveq #1, d0` (`ps4.asm:8523-8524`) and scan for the **largest**
  `max_hp - curr_hp` — the loop the section above already models;
* a technique, skill, item or vehicle skill reads **byte 0 of its own record**
  (`TechniqueData`, `SkillData`, the item record and `VehicleSkillData`,
  `ps4.asm:8529-8548`), masks it with `$F`, and takes `loc_5AFA` — `d4 =
  $7000`, `ps4.asm:8352` — for anything but `1` (`cmpi.w #1, d0 / beq.s
  loc_5B42`, `ps4.asm:8350-8351`).

Byte 0 of an ability record is its `AbilityEffectsOffs` effect id, so the test
is on the **effect's low nibble**: `$01` (and `$11`, which shares it) is re-aimed
like a swing, and every other effect — the cures, the status effects, SEALS,
RIMIT — takes the mirrored loop.

`loc_5AFA` (`ps4.asm:8353-8380`) is `loc_5B42` mirrored instruction for
instruction: the four enemy slots in order (`addq.w #1, d5 / cmpi.w #9, d5 /
ble.s`, `ps4.asm:8377-8379`), a slot holding no fighter or one whose
`status & $44` is set skipped (`ps4.asm:8356-8361`), `max_hp - curr_hp` per
survivor (`ps4.asm:8362-8363`), a **strictly smaller** deficit taking the slot
(`bgt.s loc_5B34`, `ps4.asm:8366`) and a larger one leaving it
(`blt.s loc_5B38`, `ps4.asm:8365`). The tiebreak is the same rule at the other
address — the `btst #0, d1` copy §4.4 W1's own note pointed at: an **equal**
deficit draws `UpdateRNGSeed2` once (`ps4.asm:8367-8372`) and the later slot
wins only when the draw's low bit is set (`ps4.asm:8371`).

**Which commands reach either loop at all is the target the command declared,
not its kind.** `loc_5BDC` (`ps4.asm:8434-8443`) returns `1` for a swing and the
vehicle's attack (`ps4.asm:8466`), `2` for a vehicle skill (`ps4.asm:8502`) and
the record's **target nibble** for a technique, skill or item
(`ps4.asm:8479-8480`, `8492-8493`); the caller enters `loc_5A98` only when that
value is 1, 2 or 3 (`subq.w #1, d1 / cmpi.w #2, d1 / bls.w loc_5A98`,
`ps4.asm:8055-8057`). So:

* an ability aimed at the **party** — a heal's or a revival's target nibble 4, 6
  or 8 — never enters the routine, and a fallen recipient keeps the aim; the
  effect's own range is what then decides a cast on one. `technique.rs`'s
  "a dead healing recipient is never replaced" was right, and so is the item
  path's paid `ItemIneffective` on a dead recipient;
* `d1 <= 5`, the character-side arm inside `loc_5ACE`, is the **weighted
  character draw** (`loc_56F0` / `Enemy_TargetCharacter`, `ps4.asm:8341-8343`),
  and the cell it writes is the low byte of `Current_Target_Index`
  (`$FFFF4145`). That arm belongs to an enemy attacker's own command — its cell
  is kind 1 (`ps4.asm:7932`) with a character slot as the aim
  (`ps4.asm:7935`) — and `engine::take_turn` already makes exactly that draw,
  with exactly that `$44` list, before the enemy's action;
* an AUTO battle's command skips `loc_5A98` altogether and re-aims out of
  `MacroSpecialActionTable` / `MacroSpecialActionOffs` (`ps4.asm:8078-8104`),
  which is a rule of its own and is not modelled here.

**PORT BUG — three paths each invented their own fallback, and none of them was
this rule.** `technique.rs` replaced a fallen enemy with the first *eligible*
one and only for a nibble-1 record; `skill.rs` replaced any fallen aim —
including a party-side one — with `targets.first()`, which for a heal aimed at a
fallen ally *invented* a recipient the cartridge never picks; `item.rs` did the
technique's version keyed on `targeting == 1`. All four single-target paths now
resolve through **one owner**,
[`rust/psiv-core/src/battle/retarget.rs`](../../rust/psiv-core/src/battle/retarget.rs):
`retarget::single_target` keeps a living aim with no draw (`status & $C4` clear,
`ps4.asm:8330-8337`), re-aims an enemy-side aim with its `scan` and the loop the
command's kind and record select (`Deficit::Largest` for `action`'s swing and
`vehicle_attack`'s, `deficit_for_effect(record.effect)` for `technique`,
`skill` and `item`), and leaves a character-side aim where it is. The private
`action::retarget_scan` is gone; its loop is the owner's `Deficit::Largest`.

Two fidelity notes, both stated rather than papered over:

* the keep test was this port's `Fighter::is_alive` (occupied and not `$44`),
  where the cartridge asks `status & $C4`, so a command aimed at a fighter
  revived earlier in the same round was kept here and re-aimed by the
  cartridge. Closed by #37: status bit 7 is `Fighter::transient`, set where
  the US code sets it (the four revive objects at `$395CE`, `$3CA16`,
  `$3D6DA` and `$3DB08`, the refill at `$14D3A`, Fusion's four absolute
  writes, and `AbilityEffect_WakeUp` at `$63EC`, which AROWS reaches) and
  cleared by `Battle_OrderTurns` (`$54DC`). `Fighter::keeps_aim` is the one
  `$C4` predicate: `retarget::single_target` keeps an aim with it, and
  `engine::take_turn`'s turn skip (`$EE`) and enemy target refresh read the
  same flag instead of scanning the round's events;
* `loc_5AFA`'s `d4 = $7000` sentinel is transcribed as-is, and no fighter in the
  pack can present a deficit that large, so in this port it never rejects a
  living slot. A scan that takes no slot is `None` here where the cartridge
  leaves `d3`'s initial slot 6 in `Current_Target_Index` (`ps4.asm:8348`,
  `8409`) — the walk has just shown that slot holds no fighter or an out one, so
  the caller's own "no target" turn is the same battle outcome without an aim at
  an empty slot.

**Corrections to the record above.** Two of its sentences are now stale. The
first is its loop rule: "every other command — a technique, skill or item —
runs the mirrored loop at `loc_5AFA`" is not what the dispatch says. What enters
the routine at all is the record's *target* nibble, and which loop it then takes
is the record's *effect* id: a damaging technique, skill or item (effect `$01`)
takes the largest-deficit loop exactly as a swing does, and only the other
effects take the mirror. The second is its last sentence about the unit tests —
"an enemy attacker keeps the port's first-survivor fallback" — which no longer
holds: `candidate_targets`' character-side answer is now the owner's own "the
aim stays", and a swing's reach (living enemies) discards it, so
`action_retarget_tests.rs`'s case is
`an_enemy_attackers_character_side_aim_is_not_this_functions_to_move` and an
attack pointed at a friend resolves nothing instead of swinging at the first
enemy. Likewise `an_attack_cannot_reach_its_own_side` (`action.rs`) no longer
expects that scan to draw.

Unit tests: `battle/retarget_tests.rs` — a living aim kept by **both** loops with
no draw; the unique minimum and the unique maximum taken with no draw; a tie in
either loop costing exactly one draw, even keeping the earlier slot and odd
taking the later; a second pair equal to the running extreme drawing again; the
scan that takes no slot reporting nothing to re-aim at (and the technique path's
own paid but empty outcome); the effect-nibble dispatch (`$01`/`$11`/`$21` →
largest, everything else → smallest); and one real command of each kind that
enters the loop — a swing (largest), FOI (largest), VOL (smallest), Crosscut
(largest), Earth (smallest) and DYNAMITE (largest), plus the vehicle's own
attack, kind 6, in `vehicle_attack_tests.rs` — each with the *other* extreme out
of the old fallback's reach so the assertion discriminates. Negative
control: with `technique.rs`'s old `targets.first()` fallback restored, three of
those tests fail —
`a_damaging_technique_re_aims_by_the_largest_deficit` and
`a_non_damaging_technique_re_aims_by_the_smallest_deficit` on
`left: Some(FighterId(7)), right: Some(FighterId(8))` (the old fallback's first
living enemy), and `a_technique_tie_costs_one_draw_and_the_draw_picks_the_slot`
on `left: 16, right: 17` for the tiebreak draw it never makes.

**ORACLE-VERIFIED (#37, 2026-11-05).** The record above was written while
no capture could show this rule (the force tool had only the attack and defend
policies, no party knew a single-target non-damaging technique, and the
extractor named no command). Party command scripts closed all three
(`docs/oracle/BATTLE_ORACLE_FORCED.md` section 9), and the recipe driver
`python3 -m oracle.sweep.forced_cases` teaches a member the technique its
script names. Formation 2's undelayed draw opens with an ambush, so the
capture is the `oracle.force` command the driver records in its
`commands.jsonl`, rerun with `--delay 1`.
`replay_fixtures/retarget/vol_mirror_d1.json` is formation 2
(four MONSTERFLY): Chaz, at agility 255 and attack 999, kills enemy
6; Alys's wide swing leaves deficits 8, 7 and 8 on enemies 7, 8 and 9; Hahn's
VOL (effect 2), ordered at the fallen 6, then lands on enemy 8, the unique
smallest deficit, with its one instant-death roll and no tiebreak draw, and
kills it. The largest-deficit loop would have taken 7. The fixture replays
exactly.

The attack side's check also passes: the twelve re-captured formations replay exactly with the
largest-deficit loop, tiebreak draws included
(`docs/oracle/BATTLE_ORACLE_SWEEP.md` §4.4 W1/W4).
