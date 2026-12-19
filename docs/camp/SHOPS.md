# Shops, inns and what they charge

Scout + extraction, 2026-08-15. Every address below was verified against the
retail image (`Phantasy Star IV (USA).md`, sha256 `511f35cc…`) before it was
used; `reference/ps4disasm` supplies the labels only. Citation standard is
`docs/battle/BATTLE_RULES.md`'s: a claim is either a byte offset you can check or it
is marked as an inference.

Extractors: `rust/psiv-pack/src/shops/tables.rs` (the two tables),
`rust/psiv-pack/src/shops/flow.rs` (the six routines), `rust/psiv-pack/src/shops/mod.rs`
(`runtime-pack/shops.json`). Tests: `cargo test --manifest-path rust/Cargo.toml -p psiv-pack --lib shops::`.

---

## 1. The three systems behind one counter

| system | table | retail | count |
|---|---|---|---|
| what a shop sells | `ShopInventories` | `$0681A4..$0682A3` | 49 lists |
| where a counter is | `loc_68394` | `$068394` | 68 rows |
| what an inn charges | `loc_68112` | `$068112` | 18 words |
| which greeting a shop uses | `loc_68136` | `$068136` | 49 words |
| which portrait a keeper has | `ShopPortraitGroupsPtrs` | `$067FFE` | 2 groups, 18 + 49 |

The four data tables are flush against each other: the shopkeeper portrait
group ends exactly where `loc_68112` begins, which is what bounds it, and
`ShopInventories` ends at its `even` pad byte before `loc_682A4`. Neither
length is carried as a constant anywhere in the extractor.

## 2. How a shop opens

`Interaction_ChkObjects` → `loc_59148` → `loc_65D12` (`$065D12`) →
`Interaction_ChkShop` → `Game_Mode_Routine = $18` (`FieldRoutine_Shop`).

`loc_65D12` walks `loc_68394` comparing three words against the *object* the
interaction matched:

```
41F9 00068394   lea     (loc_68394).l, a0
3438 EC28       move.w  (Field_Map_Index).w, d2
0C50 FFFF       cmpi.w  #$FFFF, (a0)        ; terminator
B450 / B068 0002 / B268 0004                ; map, x, y
31E8 0006 ECD0  move.w  $6(a0), ($FFFFECD0).w
5048            addq.w  #8, a0
```

Entry: `(map id, x, y, group<<8 | index)`, eight bytes, `$FFFF`-terminated.
`$FFFFECD0` is the selector the whole rest of the system reads: high byte the
group, low byte (`$FFFFECD1`) the index within it.

### Finding 1 — the counter tile is not the trigger

`docs/source-notes/formats.md` currently says a shop-location entry "lands on a type-`$C`
cell". **That is a correlation, not the rule.** The scan never touches the
collision grid; its caller (`loc_59148`) has already matched an object and
passes that object's `$30`/`$34` position. The table is keyed by **the
shopkeeper's position**.

The emitted census measures the correlation exactly — `counter_collision`:

| collision under the named cell | counters |
|---|---|
| `$C` shop | 52 |
| `$0` normal floor | 13 |
| `$8` solid | 3 (the dead rows, §5) |

Thirteen shopkeepers stand on ordinary walkable floor. A runtime that gated
the shop on collision type would break all thirteen. The pack therefore binds
each counter to the object standing on it: 65 of 68 rows land exactly on a
map-object placement, and `psiv_pack::shops` **refuses to build** if a
live row does not.

## 3. Buying and selling

Both prices come from the same field: the word at `$14` of the 22-byte
`InventoryData` record, binary (not BCD — it is halved with a shift and
subtracted from a long).

| | retail | instruction |
|---|---|---|
| buy | `$0651D8` | `31F0 0014 E3F8` — `move.w $14(a0,d0.w), ($FFFFE3F8).w` |
| sell | `$065758` | `3030 0014` + `E248` — `move.w $14(a0,d0.w), d0` / `lsr.w #1, d0` |

- **Buy price** is the record word, spent unchanged. Affordability is
  `sub.l` against `Current_Money` with a `bmi` refusal, so the check is on the
  full long.
- **Sell price is exactly half, rounding down** — `lsr.w #1`, so an 11-meseta
  item sells for 5. Read, not assumed; the divisor is derived from the shift
  count rather than hard-coded.

### Finding 2 — stock is unlimited, structurally

There is no stock counter anywhere. `Win_ShopBuyList` re-reads
`ShopInventories` (ROM) on every visit through `GetOffsetByID_FF_Delim`, and
the completed purchase at `loc_659D4` writes exactly two things: the first free
`Inventory` slot and `Current_Money`. Nothing decrements a shop, and nothing
could — the list lives in ROM.

The only limit is the buyer's: `Win_ShopBuyConfirm` counts occupied inventory
slots and refuses at `$28` (40) items.

## 4. Inns

Group 0 is the inn system, with its own `0..$11` index space that never reads
`ShopInventories`. `Win_ShopMessage` (`$065E90`):

```
43F9 00068112   lea     (loc_68112).l, a1
1038 ECD1       move.b  ($FFFFECD1).w, d0     ; inn index
D040            add.w   d0, d0                ; word entries
43F1 0000       lea     (a1,d0.w), a1
1629 0001       move.b  $1(a1), d3            ; low byte = rate
4EB9 0005803A   jsr     (CalcWinIDAndCharNum).l
C6F9 FFFFE3F0   mulu.w  (Win_Char_Num).l, d3  ; x party size
31C3 E3EC       move.w  d3, ($FFFFE3EC).w     ; the bill
11D1 E3EE       move.b  (a1), ($FFFFE3EE).w   ; high byte = text variant
```

**The bill is `rate × party slots`**, where the multiplier is the number of
occupied entries in `Current_Party_Slots` (max 5). A dead party member still
counts — `CalcWinIDAndCharNum` counts slots, not survivors.

The eighteen rates, in index order: 5, 10, 20, 15, 15, 25, 50, 40, 45, 50, 80,
90, 100, 110, 120, 130, 140, 150. Four inns (2, 4, 12, 16) set the high byte
and use the alternate greeting text.

### What a night restores

`RecoverStats` (`$0662DA`) → `DoCharRecovery` (`$066306`), per occupied party
slot:

- `curr_hp` ← `max_hp`
- `curr_tp` ← `max_tp`
- `status` ← `0` (every ailment, including death)
- all eight `curr_skill_uses[n]` ← `max_skill_uses[n]`

It then calls `DoVehicleRecovery`, which restores the eight skill-use counts
for each of the three saved vehicles. That routine does **not** write saved
vehicle HP. The native inn and story-rest paths share this recovery operation.

Note that this is the *only* full-party revive in the game's economy: there is
no church or clinic service (§6).

### Finding 3 — one inn runs a scene instead of a night

`$066148`: `0C78 0006 ECD0` — when the selector is exactly `6` (group 0 index
6, the Aiedo counter), and **both** `EventFlag_Zio` ($42) and
`EventFlag_GirlsCaught` ($46) are clear, resting calls
`Event_GirlsSneakingOut` instead of an ordinary night. The routine saves and
restores the bill, selector and text variant around the call, so the
transaction completes normally afterwards.

The exact order, which is what the port reproduces (`Win_RestConfirm`,
`ps4.asm:136310-136483`):

| # | Step | Lines |
|---:|---|---|
| 1 | the bill (`rate × occupied slots`) against the purse; a short purse prints the refusal and leaves | `:136367-136375`, refusal at `loc_662AA` `:136484-136503` |
| 2 | the "welcome" line, then twelve VBlanks (`moveq #$B` + `dbf`) | `:136376-136387` |
| 3 | `RecoverStats`: every occupied slot's HP, TP, status and eight skill uses, then `DoVehicleRecovery` | `:136388`, body `:136503` |
| 4 | fade out, music stop | `:136389-136390` |
| 5 | selector `6` **and** both flags clear → save the palette block, the bill, the selector and the text variant, call `Event_GirlsSneakingOut`, restore all four, mark the palette saved | `:136391-136410` |
| 6 | charge the bill: `sub.l d0, (Current_Money).w` | `:136411-136414` |
| 7 | draw the purse line and its window, sixty VBlanks, restore the palette, rebuild sprites, fade in, restore `Saved_Sound_Index` | `:136415-136463` |
| 8 | the "rest well" line and its arrow, then every open window is destroyed | `:136464-136483` |

So the party is **restored before** the scene and **billed after** it, and the
window is destroyed for the scene's whole run and rebuilt over the closed
transaction afterwards. The port splits the transaction at that seam:
`psiv_runtime::InnOpening` and `Runtime::inn_begin` price the bill and recover
the party, `Runtime::rest_event` answers which rests run a scene, and
`inn_charge` closes the bill when the scene ends, in
`rust/psiv-runtime/src/shop.rs` and `session/menu_scene.rs`. `InnResult`
(`AiedoEventPending` included) is gone: the session runs one transaction in two
halves, so there is no "pending" state left to model.

`rust/psiv-runtime/tests/session_menu_scenes.rs::the_aiedo_inn_rest_runs_the_scene_between_recovery_and_the_bill`
and its flagged control cover the isolated pad path. START and CONTINUE clear
the pending handoff alongside other per-frame menu state, preventing an old
Aiedo bill from being charged when a later scene ends.

## 5. Finding 4 — three shops were cut and their table rows left behind

Three `loc_68394` rows name map `$41` (Tonoe) at position `(0, 0)`:

| row | rom | selector | inventory |
|---|---|---|---|
| 21 | `$06843C` | `$0109` | 9 |
| 22 | `$068444` | `$010A` | 10 |
| 23 | `$06844C` | `$010B` | 11 |

Position `(0, 0)` is the top-left corner and no object occupies it, so these
rows can never match. **Shop inventories 9, 10 and 11 are unreachable in
play**; Tonoe's only live counter is its inn.

This qualifies the existing 49-shop proof rather than breaking it. The claim in
`docs/source-notes/disassembly-discrepancies.md` that the location table's entries "cover indexes `0..$30` with
no gaps" is still true of the *bytes* — but three of those references are dead,
so the reachable set is 46. `census.unreachable_inventories` records it.

## 6. Finding 5 — there is no church or clinic mechanism

Checked, because the brief asked. The shop system has exactly three groups
(`0` inn, `1` shop, `2` shop with alternate greeting) and the location table
contains only those three values. Nothing else in the game consults
`$FFFFECD0`, and no second counter table exists.

The church and clinic maps (`MapDataMan_JutChurch`, `MapDataMan_KadaryChurchPeople`,
`MapDataMan_MeeseClinic*`) are ordinary `MapDataManager` entries — flag-gated
object despawns, already extracted in `docs/field/MAP_EFFECTS.md` — with ordinary
dialogue. Revival and cure are items and techniques; the inn is the only paid
service in the game.

## 7. Who is behind the counter

`Win_ShopMeseta` (`$065E04`) selects the portrait:

```
41F9 00067FFE   lea     (ShopPortraitGroupsPtrs).l, a0
1038 ECD0       move.b  ($FFFFECD0).w, d0     ; the group
0C00 0002       cmpi.b  #2, d0
6604 / 103C 0001                              ; group 2 reads group 1's
```

Two groups: 18 innkeeper pointers at `$068006`, 49 shopkeeper pointers at
`$06804E`. Between them they name **eight** distinct portraits — the seven
`ArtNem_ShopkeeperDialPortrait1..7` and `ArtNem_BakerDialPortrait`, which
only shop `$1D` (the Aiedo bakery) uses.

The greeting itself is assembled, not stored: `loc_68136`'s word per shop
gives a text variant (high byte, one of two) and a trade-noun fragment (low
byte, one of the three pointers at `loc_68198`), which are concatenated around
the shop's name fragment.

**Shopkeeper lines are not dialogue-tree entries.** Talking to a shopkeeper
routes to `FieldRoutine_Shop` before the dialogue tree is ever consulted,
which is why most shop objects carry `dialogue_id` 0. The pack binds the
portrait and the greeting selector per counter; the fragments themselves are
window text and stay with the dialogue half.

## 8. What is emitted

`runtime-pack/shops.json`, one file rather than a per-map section: a counter is
looked up by `(map, position)` once, when the player talks to somebody, and the
price and inn rules are global. A consumer wanting a per-map view builds it in
one pass over `counters`.

```
rules         the six decoded routines, with their retail offsets
counters      68 rows: map, position (pixels and cells), selector, group,
              the bound shopkeeper object, portrait, greeting, collision
inventories   49 lists, every item with buy_price and sell_price
inns          18 rates, each with cost_by_party_size for 1..5
census        the counts and every anomaly above
```

`manifest.shops` carries the file hash, the three counts, the price rules and
the census.

## 9. The boundary

Not extracted, deliberately, per the brief's "data and rules, not window
plumbing":

- the shop menu state machine (`Win_ShopBuySell` and the eight windows around
  it) — which window opens next, cursor placement, tile composition;
- the greeting text fragments themselves;
- the bakery's `$1D` special-case flow (it skips the buy/sell menu and opens
  the buy list directly) beyond recording that group 2 exists and which shop
  index takes it.

None of these change what a shop sells or charges.

## 10. Who reads it in the port

`psiv-data` loads `shops.json` with the rest of the pack (`ShopData`), and the
runtime session owns the shop and inn window
(`rust/psiv-runtime/src/session/shop.rs`): which counter a talk across a `$C`
cell opens, the buy list, the "nothing to sell" refusal, the inn bill and the
page order. [The software layer](SHOP_LAYOUT_DECODED.md) draws that view
and the Bevy host presents the resulting texture. A sale pays half the item record's price word
(`ps4.asm:135570`, `InventoryData` `$14`) for **any** item the party holds, read
from `battle/equipment.json`'s `meseta_cost`; the shell used to read it only from
the stock lists, so an item no shop stocks paid nothing.

Buttons are the cartridge's: every shop routine confirms on
`ButtonSpeak_Mask|ButtonCamp_Mask` and backs out on `ButtonCancel`
(`ps4.asm:134986`/`135010` for the BUY/SELL menu, `136334-136339` for the inn,
which tests Cancel first, and the same two tests through `135155-135695`); a
result line or greeting waits for any of Cancel, Speak or Camp
(`ps4.asm:135029`, `136246`); no shop routine reads Start.

Retail resets the list cursor: the buy and sell lists share
`Window_Option_Index_3`, and Cancel out of either writes zero to it
(`ps4.asm:135182`, `135508`), so a SELL visit never leaves BUY on a stale row.
The port had kept the sell cursor; it now zeroes it on the same exit, pinned by
`session_menus/shops.rs` (`the_buy_list_opens_on_its_first_row_after_a_sell_visit`).

A visit ends as the cartridge ends it (#49). A greeting's wait takes Cancel as
it takes Speak or Camp (`loc_65F74`, `ps4.asm:136233-136249`). Cancel at the
BUY/SELL menu says the shopkeeper's farewell (`Win_ShopBuySell`'s `loc_65014`,
`ps4.asm:135009-135045`), and Cancel or NO at the inn's bill says the
innkeeper's (`Win_RestConfirm`'s `loc_660B6`, `ps4.asm:136345-136366`); each
waits for `Cancel|Speak|Camp` and then destroys every window. An inn's result
line, the morning's or a refused bill's, closes the window when acknowledged
(`ps4.asm:136459-136481`, `136484-136501`). The lines come from the pack:
`shops.json`'s `lines` holds `loc_682A4`'s four farewells and the inn's two,
decoded through the dialogue charset by both pack builders, and each is picked
by the counter's text variant, the `$FFFFE3EE` that `Win_ShopMessage` writes
(`ps4.asm:136155-136232`): an inn's rate word's high byte, a shop's greeting
word's, and 2 at the bakery (shop `$1D`) or 3 at the alternate group's other
counter. The tests are `rust/psiv-runtime/tests/session_menus/shops.rs`.

Three page-graph differences remain. The cartridge's ordinary shop greeting has
no wait at all: `loc_65F74` opens the BUY/SELL window on the pass after the
greeting is printed, where the port waits for a press. Cancel out of either
list says the cartridge's line from `loc_68354` (`loc_65244`,
`ps4.asm:135181-135194`) where the port's menu shows its own. And the bakery
opens its buy list directly (`loc_66000`, `ps4.asm:136287-136307`) and leaves
from it with its farewell (`loc_65278`, `ps4.asm:135195-135208`), where the
port shows the BUY/SELL menu.
