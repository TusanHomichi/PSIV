# Shop and inn layout decode

Piata is the Tier-1 shop oracle target. These captures were made from the
retail core with the tapes in `oracle/tapes/23_piata_shop_reach.tape` and
`oracle/tapes/26_piata_inn_reach.tape`; the tapes walk from the live new-game
route rather than teleporting the party to a counter.

## Evidence

| surface | tape mark | state | retail frame | result |
|---|---|---|---:|---|
| shop shell | `shop_open` | `oracle/states/shop_piata_open.json` | 9461 | item shop mode entered |
| shop greeting | `greeting_drawn` | `oracle/states/shop_piata_greeting.json` | 9581 | keeper portrait and greeting |
| buy list | `buy_list` | `oracle/states/shop_piata_buy_list.json` | 10309 | `MONOMATE`, 20 MST |
| buy quantity/confirm | `quantity_screen` | `oracle/states/shop_piata_buy_confirm.json` | 10433 | quantity pane and item confirm |
| sell list | `sell_list` | `oracle/states/shop_piata_sell_list.json` | 10929 | sell mode entered |
| sell selection | `sell_confirm` | `oracle/states/shop_piata_sell_confirm.json` | 11053 | `MONOMATE` selected |
| sell yes/no | `sell_yes` | `oracle/states/shop_piata_sell_yesno.json` | 11173 | 10 MST confirmation |
| inn greeting | `inn_greeting_drawn` | `oracle/states/shop_piata_inn_greeting.json` | 9429 | keeper portrait and greeting |
| inn yes/no | `rest_confirm` | `oracle/states/shop_piata_inn_confirm.json` | 10152 | 10 MST, yes/no |
| post-night | `night_wake` | `oracle/states/shop_piata_inn_night.json` | 10576 | money and return greeting after the night |

The shop route starts at Piata Academy, joins Alys, takes the item-shop door,
and reaches the keeper at map `$001B`, object 0, position `(33,30)`. The inn
route reaches map `$0019`, object 0, position `(41,30)`. In both rooms the
party stands one cell below the keeper and faces up. This matters: the table is
bound to the keeper's object position, not to the `$C` collision tile in front
of it.

The exploratory route tape `oracle/tapes/41_piata_route_probe.tape` is retained
as negative evidence. The offline route planner/navigator stopped on live
object state; it is not used as the authoritative shop route.

## Camera and screen coordinates

The shop windows use the Genesis 320x224 frame: 40x28 cells, 8x8 pixels per
cell. The raw Plane A dump is a 64x32 circular buffer, so the screen decode
must apply the camera offset before rectangle detection.

| capture | camera foreground/background pixels | buffer offset in cells |
|---|---:|---:|
| Piata item shop | `(376,408)` | `(47,51)` |
| Piata inn | `(504,408)` | `(63,51)` |

For screen cell `(x,y)`, the decoded word is the raw word at
`((x + offset_x) mod 64, (y + offset_y) mod 32)`. The renderer constants below
are screen coordinates, never raw buffer coordinates.

## Decoded outer windows

All rectangles are inclusive of their frame and are listed as
`(x_cell, y_cell, width_cells, height_cells)` followed by pixels.

| constant | retail surface | cells | pixels | evidence |
|---|---|---|---|---|
| `MONEY` | meseta strip | `(2,2,13,3)` | `(16,16,104,24)` | camera-remapped decoder |
| `PORTRAIT` | keeper portrait | `(6,7,6,6)` | `(48,56,48,48)` | capture + portrait window geometry |
| `MAIN_MESSAGE` | greeting/result text | `(3,20,34,6)` | `(24,160,272,48)` | camera-remapped decoder |
| `BUY_SELL_MENU` | `buy` / `sell` | `(5,14,8,5)` | `(40,112,64,40)` | camera-remapped decoder |
| `BUY_LIST` | item and price | `(14,6,20,3)` | `(112,48,160,24)` | camera-remapped decoder |
| `TRADE_CONFIRM` | both purchase and sale yes/no | `(7,13,7,5)` | `(56,104,56,40)` | tape 23 frames 10405 and 11173 |
| `SELL_ITEM` | selected inventory item | `(18,2,14,3)` | `(144,16,112,24)` | camera-remapped decoder |
| `INN_CONFIRM` | stay yes/no | `(6,14,7,5)` | `(48,112,56,40)` | camera-remapped decoder |

The fixed text anchors used by the shop renderer are:

| text | cell origin |
|---|---:|
| purse | amount ends at `(9,3)`, suffix at `(11,3)` |
| `buy` | `(8,15)` |
| `sell` | `(8,17)` |
| buy item name (`MONOMATE`) | `(17,7)` |
| buy price | ends at `(32,7)` |
| sell item name (`MONOMATE`) | `(21,3)` |
| trade yes/no | `(10,14)` and `(10,16)` |
| inn `YES` | `(9,15)` |
| inn `NO` | `(9,17)` |
| main message lines | `(4,21)` and `(4,22)` |

### Which frame shows the page

The evidence table records host frames at marks. A mark labels the first
frame of a step. A panel may still be opening, or the cursor sprite may
be blinking. In particular, frame 10433 has the stock row but no visible
choice box. The earlier frame 10405 and the sell frame 11173 each show
the entire box. They correct the provisional `BUY_QUANTITY` and `SELL_PANE`
measurements. Both use the same seven-cell frame, with the first cursor
at pixel (64,112). See `Win_ShopBuyConfirm` and `Win_ShopSellConfirm`
(`ps4.asm:135225-135230`, `:135535-135540`).

The paired choices have a hollow marker on each row under a red selection
(`Win_ShopBuySell`, `Win_RestConfirm`). A single selected stock row carries
its own red marker, as does the selected inventory row. The price uses
the last five interior cells, while `Win_ShopMeseta` writes seven digits
from the ten-digit buffer starting at offset three. It promotes the
keeper's portrait to the same square in both rooms. The builder extracts
the shopkeeper sheets in `rust/psiv-pack/src/shops/portraits.rs`.

### Reproducing the software comparison

Use the [capture command](../../oracle/CAPTURE.md) with a fresh local
`oracle/frames/shop-piata` directory. Record the two disjoint lists
below with `--dump-frames`. Keep the captures private.

| Tape | Host frames | Windows in addition to the purse and portrait |
|---|---|---|
| `26_piata_inn_reach` | `9429,10152` | stay choices on the second frame |
| `23_piata_shop_reach` | `9581,10309,10405,10777,10901,11025,11173` | buy/sell on all seven, stock on 10309 and 10405, inventory on 11025 and 11173, confirmation on 10405 and 11173 |

Run `cargo test --manifest-path rust/Cargo.toml -p psiv-frame --test oracle_shop -- --nocapture`.
With the retail pack and captures present, the test verifies the full
PNG and RGB24 digests and requires opaque, exact windows. A partial set
fails. It opens counter rows 0 and 12 directly and navigates the native
pages with pad input. Counting overlapping boxes once per frame gives
77,824 compared pixels across the nine frames. No message window matches
in full on the sampled pages. The comparison excludes those windows,
the surrounding field, cursor blink timing and the path to each counter.
The single displayed row does not establish multi-page list geometry.

## Decoder delta and provisional surfaces

The existing `psiv-oracle decode-layout` (`rust/psiv-oracle/src/decode_layout/`) and `oracle/host` were run read-only.
The decoder's generic self-check passes for all ten state files, but its output
is not a shop layout contract:

* it assumes the raw top-left 40x28 words are already the visible screen;
* `_rectangle_kind` contains battle-specific rectangle knowledge;
* every shop output is consequently labelled `psiv_battle_layout`, and most
  shop text/rectangles disappear until the camera wrap is applied;
* number tiles, cursor chrome, and portrait art are not decoded as shop
  semantic fields.

The `oracle/layouts/shop_piata_*.json` files preserve those unmodified tool
outputs. This document records the camera-remapped evidence needed by the
implementation and exposes the tool gap instead of changing the oracle.

All requested normal Tier-1 screens were reachable. The affordability refusal,
inventory-full refusal, and insufficient-inn-funds refusal were not reached on
the Piata tapes; their text/result state is **PROVISIONAL** and is implemented
from the decoded disassembly rules in `docs/camp/SHOPS.md` and `ps4.asm` until a
dedicated refusal tape is authorized. Vehicle recovery and the eight skill-use
fields are also **PROVISIONAL/UNMODELED** in the current runtime state shape;
the runtime seam reports that boundary rather than pretending those fields
exist.
