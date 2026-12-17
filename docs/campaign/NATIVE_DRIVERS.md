# Native drivers: what the tape retires and what stays

The generic replay driver (`tools/native/native_tape.gd`, entered through
`psiv-native-verify tape` or `psiv-native-verify route`) replays the campaign
runner's own pad tape and compares every chapter save byte for byte
([native tape replay](CAMPAIGN_RUNNER.md#native-tape-replay)). It replaced the
bespoke per-hop Godot drivers that once covered the campaign. This document
lists, driver by driver, what each one checks, which chapter of the tape covers
it, and whether it stays in `tools/native/`.

The [shared tape sequencer](../scenes/SOFTWARE_FRAME.md#shared-presentation-observer)
decides which pad to apply and verifies the handoff, consumed inputs and
post-stop freeze. Godot applies those buttons through its input actions.
The driver records the results in `native.json` for the verifier.

## The rule behind the decisions

The retired drivers were removed in commit 138da9f; `git show
138da9f^:tools/native/<name>.gd` prints one.

A driver is **retired** when it plays a stretch of the story route the tape
plays: the tape replays the same pads from New Game and its chapter saves
(party, stats, equipment, inventory, purse, flags, map, cell) match the native
game's bytes, which is a stronger state check than the driver's own
assertions. Ten of the twelve retired drivers are named as sources in
`rust/psiv-campaign/routes/main.json`, which was transcribed from them; the other
two are variants of a named one (`native_alshline_retreat` of
`native_alshline`, `native_bioplant_recovery` of `native_bioplant`).

A driver is **kept** when it starts from an isolated fixture or a debug
selector and exercises a branch the route never presses (a cancel, an undo, a
defeat, a full pack, a slot other than 1, an ability the policies do not
choose), or when its product is a capture or a comparison with the original
game. The tape carries no such branch: its pads come from the runner's
controllers and policies, and it does not branch from its recorded pads. Frame-addressed captures and
read-only state probes observe those pads ([presentation observations](CAMPAIGN_RUNNER.md#frame-addressed-presentation-observations)).

What the tape proves and does not prove follows
[AGENTS.md](../../AGENTS.md#verify-the-claim-you-intend-to-make). The continuous replay never loads a save, so persistence is checked by its own
entry point: `tools/verify_native_route.py --continue-probes` loads each chapter
save in a fresh process through the title's CONTINUE and requires the
snapshot to re-encode the same bytes. The
[Bevy route backend](CAMPAIGN_RUNNER.md#replay-a-campaign-with-bevy) checks
the same save boundary without a display.

The [battle observation](../../rust/psiv-frame/src/harness/battle.rs)
reports the command menu and enemy animation at the last completed tick.
It reads the presentation stage, so a static battle fixture can have
visible enemies even when the session has no live roster. Godot adds
its stage child count to each enemy record. A client without a retained
node tree leaves that count null.

## Inventory

Chapters are the 50 of `routes/main.json` at digest `40c7f505ecc5c357`
(index in parentheses).

### Retired: they replay a stretch of the route

| Driver | What it proved | Covering chapter | Decision |
| --- | --- | --- | --- |
| `native_route` | One START, Piata and the Academy on foot, conversations, Igglanova's battle through the menu, the way out to Motavia | `academy` (0): 32,308 frames, 4 battles, the scripted Igglanova fight | Retired. It also took a camp SAVE and captured PNGs at fixed legs; the route SAVEs from chapter 1 on and the replay takes no per-leg capture |
| `native_motavia` | CONTINUE from the Academy save, camp RES recovery, the way to Holt and Holt's conversation | `holt` (1) | Retired. Its CONTINUE half is the per-chapter probe |
| `native_tonoe` | Holt to Rune and Dorin, the paid inn, the Dorin YES/NO prompts, Gryz joining | `rune-dorin` (2) | Retired |
| `native_alshline` | Gryz's door, the basement, the Alshline chest, an ordinary SAVE back in town | `alshline` (4); the chest is the route's first `open_chest`. The grinding of `basement-training` (3) is the route's own addition | Retired |
| `native_alshline_retreat` | The same quest using RUN on random encounters | The `run_unless_boss` policy of `rune-dorin` (2), `alshline` (4) and `zema-rescue` (5) presses RUN from the battle menu | Retired |
| `native_zema_return` | Rest, back through the pass, Zema's rescue boss, the post-battle conversation, SAVE | `zema-rescue` (5) | Retired. The named tape captures in `campaign_presentations.json` and `psiv-native-verify zema` (`rust/psiv-native-verify/src/zema.rs`) check its resident palette, 50 pages and Igglanova entrance |
| `native_zema_outfit` | Purchases at two counters with exact prices, equipping through the camp, a paid rest, SAVE | `zema-outfit` (6): 6 buys, 7 equips, one `rest_inn` | Retired. Its hand-selector cancel check is now `cancelling_the_hand_selector_changes_neither_equipment_nor_the_pack` in `rust/psiv-runtime/tests/session_menus/hand_cancel.rs`, through ordinary pad input |
| `native_zema_training` | Birth Valley battles and paid Zema rests to a target level | `zema-training` (7), policy `train_with_inn` | Retired |
| `native_zema_armour` | Carbon suits bought and equipped for Alys and Chaz | `zema-armour` (8) | Retired |
| `native_bioplant` | The BioPlant doors, elevators, encounters, poison cures and dialogue to Rika, with the alarm palette captures | `bioplant-elevators` (9), `bioplant-rika` (11), policy `bioplant_survival` | Retired. The named alarm tape captures in `campaign_presentations.json` feed `psiv-native-verify alarm` (`rust/psiv-native-verify/src/alarm.rs`) |
| `native_bioplant_recovery` | One BioPlant encounter, normal recovery, SAVE | `bioplant-elevators` (9): 4 battles, each followed by the camp recovery | Retired |
| `native_post_rika` | Zema's inn, then the opened northern crossing to the bank | `north-bank` (12) | Retired |

### Retired through a separate input tape

`native_party_order` covered STATE and ORDER, including pick, undo, cancel,
commit and SAVE. Chapter `bioplant-order` (10) commits the order and saves it.
The [ORDER validation](../camp/PARTY_ORDER.md#validation) exercises the other
choices on both hosts and checks the menu captures and save against the
original game's frames and RAM.

### Kept: isolated fixtures, branches the route never presses, captures

| Driver | What it proves | What the tape does not carry | Decision |
| --- | --- | --- | --- |
| `native_continue.gd` + `psiv-campaign verify-continue` | Fresh-process title CONTINUE from slot N, one field step, an ordinary SAVE into slot 2, and the exact bytes that may change between the two files | The tape reads and writes slot 1. The [Bevy resave check](../camp/SAVE_FORMAT.md#fresh-process-continue-and-resave) also exercises different source and destination slots and an optional inventory row | Kept for Godot input and viewport checks |
| [Field abilities](#field-abilities-and-chests) | Field RES and RECOVER from the camp: target cancel leaves HP and TP unchanged, exact TP and use costs | The route casts RES in recovery but never cancels, and never uses RECOVER | `camp-fixture --mode camp-abilities` |
| [Chests](#field-abilities-and-chests) | Meseta, item and full-pack chests: the discard, compact, return and necessary-item protections, the "already open" message | The route opens three chests with room in the pack | `camp-fixture --mode chest\|chest-white\|chest-meseta\|chest-full` |
| [Using pipes](../field/TRAVEL.md#record-both-journeys) | ESCAPIPE and TELEPIPE from ITEM: a blocked cast is not consumed, browsing and cancel are free, the right duplicate is spent | No route objective uses a pipe | `camp-fixture --mode pipes` |
| [Travel techniques](../field/TRAVEL.md#record-both-journeys) | HINAS and RYUKA from TECH: destination, cancel, save | No route objective casts a travel spell | `camp-fixture --mode travel` |
| [Party status](#battle-rewards-and-party-status) | A reordered five-member party in battle, three-digit summaries, every STATUS page, SAVE into slot 2 | The route never opens STATUS | `camp-fixture --mode status` |
| [Defeat and CONTINUE](#defeat-and-continue) | Poison steps, defeat notices, the game-over title and CONTINUE again | A lost battle halts the runner. No tape contains a defeat. | `psiv-bevy-preview field-status` |
| [Battle rewards](#battle-rewards-and-party-status) | Learned-ability messages (TSU, WAT), slots and spent uses after normal attacks, SAVE into slot 2 | The saves carry the learned state; the messages and slot 2 are not asserted | `camp-fixture --mode progression` |
| [CRASH and BROSE](#battle-rewards-and-party-status) | Spend a skill use and TP through the two command windows | The policies choose by estimated damage | `camp-fixture --mode death-abilities` |
| [RIMIT](#battle-rewards-and-party-status) | Put enemies to sleep and check the TP cost | No policy casts RIMIT | `camp-fixture --mode rimit` |
| [Battle recovery](#battle-rewards-and-party-status) | Cast ANTI, RIMPA, REVER and REGEN and check status before and after victory | The policies choose different recovery actions | `camp-fixture --mode battle-recovery` |
| `native_flash_attack.gd` + `psiv-native-verify flash-attack` via `verify_native_flash_attack.py` | Formations `$12` (Locusta) and `$13` (Sand Newt), two enemies each whose attack art #214 defers, against the battle-window fixture's tape 07 party: at least three flash-only attacks under DEFEND until every body is at rest, with no orphan node and no node added to the battle display (#92) | No policy defends, and the tape reads no orphan count inside a battle | Kept for Godot; Bevy checks the same formations via `psiv-native-verify flash-attack --backend bevy` (`psiv-bevy-preview flash-attack`) |
| House dialogue | Yes, No and Cancel under retail-paced text, with viewport, state and optional X11 captures | `aiedo-chaz-house` (14) answers the prompt at its own pace | Replaced by a [shared input probe and shot schedule](../scenes/SCENE_DIALOGUE.md#capture-the-house-answers) |
| `native_ending_staff.gd` + `psiv-native-verify ending staff` via `verify_ending_staff.py` | All four staff text entries at their retail plane destinations, six CRAM/clear observations against tape 47 | Isolated Ending fixture; pauses rendering between observations, without changing scene frames | Kept (capture observer) |
| `native_ending_credits.gd` + `psiv-native-verify ending credits` via `verify_ending_credits.py` | All three credits stages, 2-cell column scroll, 14-step palette ramp and third tone rise against tape 48 (full 320×224 frame) | Isolated Ending fixture; pauses rendering between observations, without changing scene frames | Kept (capture observer) |
| Post-Igglanova dialogue | Seven viewport captures from the isolated `dialogue_resume` save, without driver acknowledgements | State only | Replaced by a [shared shot schedule](../scenes/SCENE_DIALOGUE.md#capture-the-resumed-dialogue) on both hosts |
| Meeting Rika | Every distinct ready page, Holt’s exit and the end of the isolated join scene without player input | `bioplant-rika` (11) proves the join’s state | Replaced by the [shared scene observer](#capture-meeting-rika) and Bevy live planes |

### Capture Meeting Rika

Build the [Bevy capture host](../development/verification.md#compare-bevy-captures)
and use the same software Vulkan setup. Start with no launch overrides,
including `PSIV_SETTINGS`. The host uses neutral settings and an empty save
directory. Run from the repository root with the default Cargo target.

```bash
work=$(mktemp -d)
work=$(cd "$work" && pwd -P)
mkdir -m 700 "$work/saves"
python3 tools/heavy_lock.py run --class godot --slots 1 -- env \
  PSIV_RUNTIME_PACK="$(cd runtime-pack && pwd -P)" PSIV_SAVE_DIR="$work/saves" \
  PSIV_DEBUG_EVENT=0x8007 PSIV_DEBUG_RETAIL_PACE=1 \
  PSIV_DEBUG_AUTOCLOSE_SCENE=1 \
  bevy/target/debug/psiv-bevy-capture --scene meeting-rika --receipt "$work/receipt.json"
```

The [observer](../../rust/psiv-frame/src/harness/meeting.rs) records the first
dismissible appearance of each dialogue tree and line sequence. It must see
the active Holt object at age 20 or later, then a settled field with event
flag `$35` set. A missing dialogue sequence or exit fails the run.
`fixture.json` holds the state at each observation. The PNG and its receipt
tick come from the **next** completed draw, preserving the original deferred
capture. The current isolated fixture produces 115 pages, `holt-exit` and
`fixture-complete`. The [scene notes](../scenes/30_MeetingRika.md) describe
the original-game evidence separately.

### Battle rewards and party status

Use the local runtime pack, a software Vulkan adapter and a
[heavy-run reservation](../development/heavy-lock.md). Set `BEVY_PREVIEW`
to the built `psiv-bevy-preview` executable. The fixture producers
export the party **before** combat. Each writer starts with a private copy
of slot 1. The STATUS run uses the same five-member party as the RIMIT
test. It selects ATTACK through the command menu.

```sh
set -eu
umask 077
work=$(mktemp -d)
work=$(cd "$work" && pwd -P)
pack=$(cd runtime-pack && pwd -P)
mkdir "$work/saves"
PSIV_SAVE_DIR="$work/saves" PSIV_SETTINGS="$work/settings.json" \
  PSIV_RUNTIME_PACK="$pack" PSIV_PROGRESSION_SMOKE_SAVE_DIR="$work/progression" \
  PSIV_RIMIT_SMOKE_SAVE_DIR="$work/rimit" \
  PSIV_DEATH_SMOKE_SAVE_DIR="$work/death-abilities" \
  PSIV_RECOVERY_SMOKE_SAVE_DIR="$work/battle-recovery" \
  cargo test --locked --manifest-path rust/Cargo.toml -p psiv-runtime --lib -- \
  suites::progression::victory_teaches_chaz_tsu suites::combat_rimit::original_raja_rimit \
  suites::combat_death::gryz_original_crash suites::combat_recovery::original_recovery_techniques
for mode in progression status rimit death-abilities battle-recovery; do
  source=$mode
  if [ "$mode" = status ]; then source=rimit; fi
  env -u PSIV_SETTINGS "$BEVY_PREVIEW" --pack "$pack" --scratch "$work/$mode-writer" \
    camp-fixture --mode "$mode" --source "$work/$source/slot_1.sram"
  env -u PSIV_SETTINGS "$BEVY_PREVIEW" --pack "$pack" --scratch "$work/$mode-reader" \
    continue-resave --source "$work/$mode-writer/saves/slot_2.sram" \
    --source-slot 1 --destination-slot 2
done
```

The writer starts formation `$8A` at tick 30. It records both learned
techniques and the spent skill counts in `progression`, or the five-person
battle menu, summary and five STATUS pages in `status`. The other three
modes follow the active character, command list and target cursor. They
record each round before its first press, the cast messages and the party
after victory. The recovery run checks that Hahn revives with the seal and
that [battle cleanup](../battle/BATTLE_RECOVERY.md) removes it before Camp.

Each observation pairs state at tick T with the following draw. The last capture shows
the result of saving to slot 2 through STATE. A separate reader uses title
CONTINUE, walks down one cell and saves to slot 3. The CLI indices are
zero-based. See [the save comparison](../camp/SAVE_FORMAT.md#fresh-process-continue-and-resave)
for the allowed differences.

### Field abilities and chests

Set `campaign` to a [campaign save directory](CAMPAIGN_RUNNER.md)
with the four-member `02-rune-dorin` checkpoint, and set `BEVY_PREVIEW` to
the built `psiv-bevy-preview` binary. Use the local runtime pack and a
software Vulkan adapter inside a [heavy-run reservation](../development/heavy-lock.md).
The ability test needs no source save and exports slot 1 to
`PSIV_CAMP_ABILITY_SAVE_DIR`. The chest test reads `PSIV_CHEST_SOURCE_SAVE`
and writes its four seeds to `PSIV_CHEST_SMOKE_SAVE_DIR`. Each writer
starts with a private copy of slot 1 and each reader uses a fresh scratch
directory.

```sh
set -eu
umask 077
work=$(mktemp -d)
work=$(cd "$work" && pwd -P)
pack=$(cd runtime-pack && pwd -P)
mkdir "$work/saves"
PSIV_SAVE_DIR="$work/saves" PSIV_SETTINGS="$work/settings.json" \
  PSIV_RUNTIME_PACK="$pack" \
  PSIV_CAMP_ABILITY_SAVE_DIR="$work/camp-abilities" \
  PSIV_CHEST_SOURCE_SAVE="$campaign/02-rune-dorin/slot_1.sram" \
  PSIV_CHEST_SMOKE_SAVE_DIR="$work/chests" \
  cargo test --locked --manifest-path rust/Cargo.toml -p psiv-runtime --lib -- \
  suites::camp_abilities::field_techniques_use_learned_order_confirmation_costs_and_caster_mental \
  loot_tests::recording::tonoe_chest_fixtures
env -u PSIV_SETTINGS "$BEVY_PREVIEW" --pack "$pack" --scratch "$work/ability-writer" \
  camp-fixture --mode camp-abilities --source "$work/camp-abilities/slot_1.sram"
env -u PSIV_SETTINGS "$BEVY_PREVIEW" --pack "$pack" --scratch "$work/ability-reader" \
  continue-resave --source "$work/ability-writer/saves/slot_1.sram" \
  --source-slot 0 --destination-slot 1
for mode in chest chest-white chest-meseta chest-full; do
  case "$mode" in
    chest) seed=normal ;;
    chest-white) seed=white ;;
    chest-meseta) seed=meseta ;;
    chest-full) seed=full ;;
  esac
  env -u PSIV_SETTINGS "$BEVY_PREVIEW" --pack "$pack" --scratch "$work/$mode-writer" \
    camp-fixture --mode "$mode" --source "$work/chests/$seed/slot_1.sram"
  env -u PSIV_SETTINGS "$BEVY_PREVIEW" --pack "$pack" --scratch "$work/$mode-reader" \
    continue-resave --source "$work/$mode-writer/saves/slot_2.sram" \
    --source-slot 1 --destination-slot 2
done
```

The ability writer cancels RES on its target, casts it on Chaz with the
exact 3 TP cost, repairs Demi with RECOVER and saves over the private slot 1
copy. The chest writers check ordinary and white items, meseta with a full
pack, and the full-pack return, necessary-item protection, duplicate discard
and Alshline scene before saving to slot 2. Each fresh reader loads the
written slot through CONTINUE, walks down one cell and saves to the next.

### Defeat and CONTINUE

Use the local runtime pack and a software Vulkan adapter. Run inside a
[heavy-run reservation](../development/heavy-lock.md) with `BEVY_PREVIEW`
set to the built `psiv-bevy-preview` executable. The fixture test exports
two slot 1 saves on Motavia at (99, 84). Each run copies its input into
its own fresh save directory. The source slot selector is zero-based.

```sh
umask 077
work=$(mktemp -d)
work=$(cd "$work" && pwd -P)
pack=$(cd runtime-pack && pwd -P)
mkdir "$work/saves"
PSIV_STATUS_FIXTURE_DIR="$work/input" PSIV_SAVE_DIR="$work/saves" \
  PSIV_SETTINGS="$work/settings.json" PSIV_RUNTIME_PACK="$pack" \
  cargo test --locked --manifest-path rust/Cargo.toml -p psiv-runtime --lib \
  field_status_tests::status_replay_slots_start_on_the_motavia_walk -- --exact
env -u PSIV_SETTINGS "$BEVY_PREVIEW" --pack "$pack" --scratch "$work/poison" \
  field-status --mode poison --source "$work/input/poison/slot_1.sram" --source-slot 0
env -u PSIV_SETTINGS "$BEVY_PREVIEW" --pack "$pack" --scratch "$work/battle" \
  field-status --mode battle --formation 0x96 \
  --source "$work/input/battle/slot_1.sram" --source-slot 0
```

The poison walk alternates down and up for eight steps. The battle fixture
starts formation `$96` on tick 30. Both drive the title menu again after
defeat and check the restored location, party and flags against the state
at fixture start. Each `receipt.json` identifies the observed tick and
the displayed frame for each PNG. The one-tick poison flash is read immediately. Other
captures use the following draw, matching the original deferred readback.
These fixture runs check recovery in the same process. The
[separate save check](../camp/SAVE_FORMAT.md#fresh-process-continue-and-resave) uses
a new reader process.

### Replay battle inputs at scheduled ticks

Use `psiv-bevy-capture --receipt "$out/receipt.json" --battle-tape "$tape"`
with a [save-based schedule](../DEVELOPMENT.md#bevy-development-host)
and `PSIV_DEBUG_BATTLE` set to the hexadecimal formation. For the Academy
boss, set `PSIV_DEBUG_EVENT=0x6B` and `PSIV_DEBUG_AUTOCLOSE_SCENE=1`
instead. The event must reach its own battle before any button or shot.
The tape and
source save must be canonical absolute regular files outside both the pack
and the output folder. Leave `PSIV_SETTINGS`, `PSIV_NATIVE_TAPE` and other
debug selectors unset. The harness reserves `88` for its static battle and
`89` for its special probe. The tape command refuses both selectors.

Record an ordinary `psiv-tape 1` with the starting save's FNV-1a hash.
Keep the first 30 ticks neutral for battle entry and include at least one
button press afterward. Every shot needs a state path. A shot labelled
`T` sees the completed step `T-1` before input `T` is applied. For example,
to see both sides of a cursor move at tick 130, schedule ticks 130 and
131. The tape ends exactly one step before the final label. Limits are
30,000 steps and 1 MiB of encoded input.

The state file names the requested tick, completed step and last pad.
It includes the ordinary gameplay state and the shared battle menu and
enemy observations. `visible_enemies` lists the fighter slots shown by the
stage. A resolved round can already have replaced a fighter while the stage
is still showing its death. Bevy reports `null` for the Godot child count.
The receipt wraps the scheduled capture in `capture` alongside the frame
count, tape digest and pack digest. `formation` identifies an encounter.
The Academy recording carries `event` and `event_battle` instead.
The ordinary presentation certifier rejects this receipt format.

### Command captures from an isolated save

The [command suites](../../rust/psiv-runtime/src/suites/combat_capture.rs)
start each fixture from its own slot and record the actual button edges.
The first three suites use formation `8A` and wait for each window to
finish growing before reading an actor’s remembered cursor. For
[the Academy fight](../scenes/08_IgglanovaBattle.md), the slot already
has the basement arrival flag set so the preceding room-entry scene
cannot claim the event hook; its recording also waits for windows to
finish growing. Acid Breath uses formation `96` (hexadecimal) and keeps
the original eight-tick press cadence, including presses during window
growth. This reproduces the reward roll. The two `-state` labels observe
the moment before the step; their corresponding images without the suffix
show the next draw.

| Suite | Capture and state checks |
| --- | --- |
| `combat_techniques` | RES on Chaz, FOI on enemy 7 and GELUN. Inspect the technique list, the selected recipients, healing and the remaining TP. |
| `combat_skills` | EARTH, VORTEX and VISION. Reopen the list to check remaining uses after the round. |
| `combat_items` | Inspect an enemy target, an ally target and two dimmed reservations. Check the cure, healing and the two items left after use. |
| `combat_enemy_attacks` | All three fighters defend. Observe Acid Breath, the HP drop, victory, the Antidote prompt, 30 meseta and the return to the field. The command recording answers every prompt that requires confirmation, including the item drop. |
| `combat_fission` | Start alone. Defend twice and observe both births. Use Dynamite with Alys on fighter 6. Observe that slot disappear and return, then check all three enemies’ HP and the spent item. |

Run in a clean development shell with the local pack and a software
Vulkan adapter. Each export needs a fresh directory. Use the same
physical path in the schedule and the capture command.

```bash
cargo build --locked --manifest-path rust/Cargo.toml -p psiv-gate
gate=rust/target/debug/psiv-gate
"$gate" lock run --class build -- cargo build --locked \
  --manifest-path bevy/Cargo.toml --bin psiv-bevy-capture
work=$(realpath "$(mktemp -d)")
"$gate" lock run --class build -- env \
  PSIV_COMBAT_SMOKE_SAVE_DIR="$work/techniques" \
  PSIV_SKILL_SMOKE_SAVE_DIR="$work/skills" \
  PSIV_ITEM_SMOKE_SAVE_DIR="$work/items" \
  PSIV_ENEMY_ATTACK_SAVE_DIR="$work/acid" \
  PSIV_FISSION_SMOKE_SAVE_DIR="$work/fission" \
  cargo test --locked --manifest-path rust/Cargo.toml -p psiv-runtime --lib -- \
  suites::combat_techniques:: suites::combat_skills:: suites::combat_items:: \
  suites::combat_enemy_attacks::flattrplnt_acid_breath suites::combat_fission::
for suite in techniques skills items acid fission; do
  entry=(PSIV_DEBUG_BATTLE=8A)
  if [[ $suite == acid ]]; then
    entry=(PSIV_DEBUG_BATTLE=96)
  fi
  if [[ $suite == fission ]]; then
    entry=(PSIV_DEBUG_EVENT=0x6B PSIV_DEBUG_AUTOCLOSE_SCENE=1)
  fi
  dir="$work/$suite"
  mkdir -m 700 "$dir/shots/saves"
  "$gate" lock run --class godot --slots 1 -- env \
    PSIV_RUNTIME_PACK="$(realpath runtime-pack)" \
    PSIV_CAPTURE_SOURCE_SAVE="$dir/slot_1.sram" PSIV_LOAD_SLOT=1 \
    PSIV_SAVE_DIR="$dir/shots/saves" "${entry[@]}" \
    PSIV_DEBUG_SHOT_SCHEDULE="$dir/shots/schedule.json" \
    bevy/target/debug/psiv-bevy-capture --receipt "$dir/shots/receipt.json" \
    --battle-tape "$dir/commands.tape"
done
```

### Running the opening capture

The shared opening probe replaces the `native_opening` driver. The `academy`
chapter starts at START and covers the gameplay state. This separate probe
checks the return to player control in a rendered opening. It presses Up on
shell tick 3344 and releases on 3352. An earlier press on 3300–3307 landed
before the field accepted movement and left the player at the idle cell.
Godot sends `ui_up` and Bevy samples its Arrow Up binding. The harness
checks the received button without supplying a missing press.

Run in the development shell with the local pack and a clean environment.
Leave `PSIV_SETTINGS` unset for isolated, verification-neutral captures.
Start a new directory for each run. Omit `PSIV_DEBUG_OPENING_INPUT` for the
idle control. The probe requires title autostart and automatic scene
acknowledgement. It refuses retail pacing and save or fixture starts.
The opening input probe requires an explicit, nonempty `PSIV_SAVE_DIR`
before Godot inspects slots. Use a fresh private directory for each run.

```bash
cargo build --locked --manifest-path rust/Cargo.toml -p psiv-gate
gate=rust/target/debug/psiv-gate
"$gate" lock run --class extension -- cargo build --locked \
  --manifest-path rust/Cargo.toml -p psiv-godot -p psiv-native-verify
mkdir -p build/native-opening
out=$(mktemp -d "$PWD/build/native-opening/run.XXXXXXXX")
mkdir "$out/saves"
"$gate" lock run --class godot --slots 1 -- xvfb-run -a env -u PSIV_SETTINGS \
  LIBGL_ALWAYS_SOFTWARE=1 PSIV_SAVE_DIR="$out/saves" \
  PSIV_DEBUG_TITLE_SHOT=1 PSIV_DEBUG_TITLE_AUTOSTART=1 \
  PSIV_DEBUG_AUTOCLOSE_SCENE=1 PSIV_DEBUG_SCENE_TICKS=1 PSIV_DEBUG_INPUT=1 \
  PSIV_DEBUG_OPENING_INPUT=up PSIV_DEBUG_SHOT_FRAME=3360 \
  PSIV_DEBUG_STATE="$out/state.json" PSIV_DEBUG_SHOT="$out/field.png" \
  rust/target/debug/psiv-native-verify godot run --dir "$out/run-root" \
  --library "$PWD/rust/target/debug/libpsiv_godot.so" -- \
  --display-driver x11 --rendering-method gl_compatibility \
  --audio-driver Dummy --fixed-fps 60 --quit-after 3370 --log-file "$out/godot.log"
```

At tick 3360 require map `$13`, Chaz alone, no active scene and 500 meseta.
Up reaches cell `(48,18)`. The idle control stays at `(48,19)`. The
[Bevy capture host](../DEVELOPMENT.md#bevy-development-host) takes the same
opening selectors with a `PSIV_DEBUG_SHOT_SCHEDULE` entry for tick 3360,
its own fresh saves and a separate receipt. Compare the state fields and
the tripled 320×224 capture to the 960×672 game area at (160,64) in Godot's
1280×800 viewport. This checks input response and cross-host presentation.
Dialogue pacing, sound, physical controllers and cartridge comparisons
need separate evidence.

## Engine-specific checks

At `65750c25`, all 29 tracked `native_*.gd` drivers totaled 4,012 lines.
The [inventory](#inventory) groups them by what they do. The table below
counts the 9 remaining tracked `native_*.gd` drivers. To decide whether
another host could replace a driver, count each one by its remaining proof.

| Count | Drivers | What still needs a client |
|---:|---|---|
| 1 | Generic tape | Deliver pads through client input, verify fresh CONTINUE, sample memory and capture the requested campaign frames |
| 2 | Ending staff and credits | Read back the live viewport at the same event phases as the [software comparisons](../scenes/SOFTWARE_FRAME.md) |
| 1 | Flash attack | Check the displayed battle, uploaded colors and the live orphan count in Godot (`psiv-native-verify flash-attack --backend bevy` checks the same formations in Bevy under flat host telemetry, PNG verification and `bevy_verdict`) |
| 4 | Battle loading and the three palette drivers below | Inspect host textures, framing and viewport output |
| 1 | CONTINUE | Exercise the other save slots, then compare saves and captures |

Opening is replaced by the [shared opening probe](#running-the-opening-capture),
which checks the first return to control and its input response in both hosts.
Combat, skills, items, enemy attacks and Fission are replaced by
[Command captures from an isolated save](#command-captures-from-an-isolated-save).
House dialogue is replaced by the
[shared input probe and shot schedule](../scenes/SCENE_DIALOGUE.md#capture-the-house-answers),
and post-Igglanova dialogue is replaced by the
[shared shot schedule](../scenes/SCENE_DIALOGUE.md#capture-the-resumed-dialogue).
Meeting Rika is replaced by the [shared scene observer](#capture-meeting-rika)
and Bevy live planes.
Field status is replaced by [Defeat and CONTINUE](#defeat-and-continue).
Battle rewards, party status, battle recovery, instant-death abilities and Rimit
are replaced by [Battle rewards and party status](#battle-rewards-and-party-status).
Pipes and travel techniques are replaced by the camp fixture's `pipes` and
`travel` modes ([record both journeys](../field/TRAVEL.md#record-both-journeys)).
Field abilities and chests are replaced by the camp fixture's `camp-abilities`,
`chest`, `chest-white`, `chest-meseta` and `chest-full` modes
([field abilities and chests](#field-abilities-and-chests)).

Party order is replaced by the shared generic tape
([ORDER validation](../camp/PARTY_ORDER.md#validation)); see
[Retired through a separate input tape](#retired-through-a-separate-input-tape).

Four checks inspect the layer uploads and camera directly. Keep each
while its renderer ships.

| Driver | Observation a replacement needs |
|---|---|
| `native_battle_load.gd` | `StagePlane` (`z = 550`), enabled enemies and camera framing through 20 loading frames and the first frame after loading. A live renderer also checks the texture at every frame (`PSIV_LOAD_REQUIRE_UPLOADS=1` requires this). Fixtures with `PSIV_LOAD_REQUIRE_BARS=1` also require scene bars |
| `native_temporary_palette.gd` | A temporary sprite placed in `FieldCanvas` retains full-sheet line-3 colours and matching viewport pixels while line 1 cycles |
| `native_vehicle_palette.gd` | Mounted vehicle full-sheet pixels, captured viewport pixels and line 3 change together in `FieldCanvas` while line 2, transparency and placement stay fixed |
| `native_window_palette.gd` | Hiding or changing one CRAM line on `WindowPlane` affects only window layers bound to that line, with live GPU upload parity and unbind/rebind negative controls |

Keep the generic tape driver until ordinary input and fresh-process CONTINUE
reproduce the saves and named captures described in the
[campaign runner](CAMPAIGN_RUNNER.md#native-tape-replay).

## What the retirement leaves uncovered

The remaining limits of the retirement are:

BioPlant's alarm and Zema's resident-palette, 50-page and Igglanova entrance
observations have named tape captures and comparators
([commands and required labels](CAMPAIGN_RUNNER.md#frame-addressed-presentation-observations)).
Other former per-leg screenshots are not automatically requested by a replay.

- **Per-chapter replay.** A chapter cannot be replayed alone, because a save
  holds no RNG state ([why](CAMPAIGN_RUNNER.md#native-tape-replay)).
