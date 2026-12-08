//! How a shop is reached, what it charges and what an inn does: the port of
//! [retired shop_flow](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/shop_flow.py), which owns the retail citations and the table of
//! routines. Each rule is read from the instruction that applies it, pinned at
//! its retail offset by length and SHA-256 (#461), so `shops.json`'s `rules`
//! is retail's, not a copy.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::m68k::{expect, l, w};
use crate::rom::hex6;
use crate::{PackError, Rom, rom};

use super::tables::{self, SHOP_GROUPS};

/// Pinned retail sites: `(offsets, length, sha256)` (#461).
type SitePin = (&'static [usize], usize, &'static str);

const COUNTER_SCAN: SitePin = (
    &[0x065D12],
    6,
    "622725b2c6b78e62d805ce39f2e2724dee55e867ed0002e4f04500b03a3763c1",
);
const COUNTER_SCAN_CALL: SitePin = (
    &[0x059148],
    6,
    "589e07ab0cdef2e665ed63e6024774b8c003484cd6b576deab810af2734f661a",
);
const BUY_PRICE: SitePin = (
    &[0x0651D8],
    6,
    "0b4f5e58cada01e37a8b468cd50f81c9bf13fb2fa4d109f49a7bbb7aadf30fc3",
);
const SELL_PRICE: SitePin = (
    &[0x065758],
    6,
    "edb6b53756ecca5c9946d60eca996d104e5d659bf92206c54f11d08311aed2ec",
);
const INN_RATES: SitePin = (
    &[0x065E90],
    6,
    "3523965a498500981a30263dd8c69df2394883151e137382c6f07acba6e22056",
);
const INN_PARTY_MULTIPLY: SitePin = (
    &[0x065EAC],
    6,
    "ea3efbfef27db2b9fde641c26844341504730edcec6aaaf1d11bded3b0f4d81a",
);
const GREETING_SELECTOR: SitePin = (
    &[0x065ED4],
    6,
    "1b1a2a7737c29e46074b1e575a5a99a1773796dda94481028b3ca4dec9945232",
);
const PORTRAIT_GROUPS: SitePin = (
    &[0x065E04],
    6,
    "1c05ef214ef0052df76a2d18efc5aeeba69cd72c76819332bebcd654d76d97ec",
);
const RECOVER_HP: SitePin = (
    &[0x0276F4, 0x03D740, 0x03DB0E, 0x066306, 0x06E93A],
    6,
    "9d8a7a2b83006194e8e4c57ae2c8b684ef52c73f431b26c5fb03dde53da587a2",
);
const REST_EVENT: SitePin = (
    &[0x066148],
    6,
    "a1dc434a4c603e2ccf23adfe180702c5fae778e9a92fb68ee253be6ef42daac1",
);

/// `Character_Stats` offsets `RecoverStats` writes.
const RECOVERY_FIELDS: [(u16, &str); 7] = [
    (0x0E, "curr_hp"),
    (0x10, "max_hp"),
    (0x12, "curr_tp"),
    (0x14, "max_tp"),
    (0x16, "status"),
    (0x6A, "curr_skill_uses"),
    (0x6B, "max_skill_uses"),
];
/// The item record offset holding the shop price.
pub const PRICE_OFFSET: usize = 0x14;
const PRICE_BYTES: usize = 2;
/// The most party slots `CalcWinIDAndCharNum` counts.
pub const MAX_PARTY: u32 = 5;
const SKILL_SLOTS: u16 = 8;

#[derive(Default, Serialize)]
pub struct FlowRules {
    pub interaction: CounterScanRules,
    pub prices: PriceRules,
    pub inn: InnRules,
    pub presentation: PresentationRules,
    pub groups: BTreeMap<String, &'static str>,
}

#[derive(Default, Serialize)]
pub struct CounterScanRules {
    pub routine: String,
    pub called_from: String,
    pub table: String,
    pub entry_bytes: usize,
    pub terminator: String,
    pub field_map_index: String,
    pub selector_ram: String,
    pub fields: Vec<ScanField>,
    pub matches_on: &'static str,
    pub note: &'static str,
}

#[derive(Default, Serialize)]
pub struct ScanField {
    pub offset: String,
    pub compared_against: Option<&'static str>,
}

#[derive(Default, Serialize)]
pub struct PriceRules {
    pub price_offset: String,
    pub price_bytes: usize,
    pub encoding: &'static str,
    pub price_ram: String,
    pub buy: BuyRule,
    pub sell: SellRule,
    pub stock: StockRule,
}

#[derive(Default, Serialize)]
pub struct BuyRule {
    pub rom_offset: String,
    pub rule: &'static str,
    pub affordability: &'static str,
}

#[derive(Default, Serialize)]
pub struct SellRule {
    pub rom_offset: String,
    pub rule: String,
    pub divisor: u32,
    pub arithmetic: String,
}

#[derive(Default, Serialize)]
pub struct StockRule {
    pub unlimited: bool,
    pub note: &'static str,
}

#[derive(Default, Serialize)]
pub struct InnRules {
    pub table: String,
    pub entry_bytes: u8,
    pub rate_offset: String,
    pub variant_offset: &'static str,
    pub index_ram: String,
    pub party_count_ram: String,
    pub total_ram: String,
    pub rom_offset: String,
    pub cost: InnCostRule,
    pub restores: RecoveryRules,
    pub scripted_rest: ScriptedRestRule,
}

#[derive(Default, Serialize)]
pub struct InnCostRule {
    pub formula: &'static str,
    pub party_slots: String,
    pub max_party: u32,
}

#[derive(Default, Serialize)]
pub struct RecoveryRules {
    pub routine: String,
    pub per_character: Vec<RecoveryWrite>,
    pub applies_to: &'static str,
}

#[derive(Default, Serialize)]
pub struct RecoveryWrite {
    pub field: String,
    pub offset: String,
    pub bytes: u8,
    pub from: Option<String>,
    pub value: Option<u16>,
}

#[derive(Default, Serialize)]
pub struct ScriptedRestRule {
    pub rom_offset: String,
    pub selector: String,
    pub note: &'static str,
}

#[derive(Default, Serialize)]
pub struct PresentationRules {
    pub portraits: PortraitRules,
    pub greetings: GreetingRules,
}

#[derive(Default, Serialize)]
pub struct PortraitRules {
    pub pointers: String,
    pub rom_offset: String,
    pub groups: Vec<PortraitGroupRule>,
    pub alternate_group_uses: i64,
    pub note: String,
}

#[derive(Default, Serialize)]
pub struct PortraitGroupRule {
    pub group: usize,
    pub rom_offset: String,
    pub count: usize,
    pub art: Vec<String>,
}

#[derive(Default, Serialize)]
pub struct GreetingRules {
    pub table: String,
    pub rom_offset: String,
    pub entry_bytes: u8,
    pub note: &'static str,
}

/// The decoded rules, and the numbers the rest of the build reads from them.
pub struct Flow {
    pub rules: FlowRules,
    pub sell_divisor: u32,
    pub inn_table: usize,
    pub greetings_table: usize,
    pub portrait_pointers: usize,
    /// Each portrait group's art addresses, group 0 the innkeepers.
    pub portrait_groups: [Vec<u32>; 2],
}

fn ram(word: u16) -> String {
    format!("0x{:08X}", 0xFFFF_0000 | u32::from(word))
}

fn sites(
    rom: &[u8],
    (offsets, len, digest): SitePin,
    label: &str,
) -> Result<Vec<usize>, PackError> {
    for &at in offsets {
        rom::pinned(rom, at, (len, digest), label)?;
    }
    Ok(offsets.to_vec())
}

fn site(rom: &[u8], pin: SitePin, label: &str) -> Result<usize, PackError> {
    Ok(sites(rom, pin, label)?[0])
}

fn fail(message: String) -> PackError {
    PackError(message)
}

/// `loc_65D12`: the scan that turns an object's position into a selector.
fn counter_scan(rom: &[u8]) -> Result<(CounterScanRules, usize, usize), PackError> {
    let at0 = site(rom, COUNTER_SCAN, "CounterScan")?;
    let table = l(rom, at0 + 2)? as usize;
    expect(rom, at0 + 6, 0x3438, "move.w (Field_Map_Index).w, d2")?;
    let field_map_index = w(rom, at0 + 8)?;
    expect(rom, at0 + 10, 0x0C50, "cmpi.w #terminator, (a0)")?;
    let terminator = w(rom, at0 + 12)?;
    let mut compares = Vec::new();
    let mut at = at0 + 16;
    for register in ["d2", "d0", "d1"] {
        let opcode = w(rom, at)?;
        if opcode == 0xB450 {
            compares.push((0, register));
            at += 2;
        } else if opcode == 0xB068 || opcode == 0xB268 {
            compares.push((w(rom, at + 2)?, register));
            at += 4;
        } else {
            return Err(fail(format!(
                "0x{at:06X}: unexpected opcode 0x{opcode:04X} in the counter scan"
            )));
        }
        if rom.get(at) != Some(&0x66) {
            return Err(fail(format!(
                "0x{at:06X}: the counter scan's {register} compare is not followed by a `bne.s`"
            )));
        }
        at += 2;
    }
    expect(rom, at, 0x31E8, "move.w d16(a0), ($FFFFECD0).w")?;
    let selector_offset = w(rom, at + 2)?;
    let selector_ram = w(rom, at + 4)?;
    let stride = scan_stride(rom, at)?;
    if usize::from(selector_offset) + 2 != stride {
        return Err(fail(format!(
            "the counter scan reads its selector at +0x{selector_offset:X} of a {stride}-byte \
             entry; the selector is not the entry's last word"
        )));
    }
    let mut fields: Vec<ScanField> = compares
        .iter()
        .map(|(offset, register)| ScanField {
            offset: format!("0x{offset:02X}"),
            compared_against: Some(*register),
        })
        .collect();
    fields.push(ScanField {
        offset: format!("0x{selector_offset:02X}"),
        compared_against: None,
    });
    let call = site(rom, COUNTER_SCAN_CALL, "CounterScanCall")?;
    let rules = CounterScanRules {
        routine: hex6(at0),
        called_from: hex6(call),
        table: hex6(table),
        entry_bytes: stride,
        terminator: format!("0x{terminator:04X}"),
        field_map_index: ram(field_map_index),
        selector_ram: ram(selector_ram),
        fields,
        matches_on: "position",
        note: "the caller reaches this only after Interaction_ChkObjects has matched an object, \
             and passes that object's $30/$34 position. The scan never reads the collision \
             grid: a shop is bound to the shopkeeper's position, not to the counter tile in \
             front of them.",
    };
    Ok((rules, table, stride))
}

/// The `addq.w #n, a0` that steps the scan by one entry.
fn scan_stride(rom: &[u8], at: usize) -> Result<usize, PackError> {
    for probe in (at..at + 0x20).step_by(2) {
        let opcode = w(rom, probe)?;
        if opcode & 0xF1FF == 0x5048 {
            let count = (opcode >> 9) & 7;
            return Ok(if count == 0 { 8 } else { usize::from(count) });
        }
    }
    Err(fail(format!(
        "0x{at:06X}: the counter scan never advances a0"
    )))
}

/// The buy and sell rules, from the two instructions that apply them.
fn prices(rom: &[u8]) -> Result<(PriceRules, u32), PackError> {
    let buy = site(rom, BUY_PRICE, "BuyPrice")?;
    let sell = site(rom, SELL_PRICE, "SellPrice")?;
    for (at, what) in [(buy, "buy"), (sell, "sell")] {
        let offset = w(rom, at + 2)?;
        if usize::from(offset) != PRICE_OFFSET {
            return Err(fail(format!(
                "0x{at:06X}: the {what} price is read from item offset 0x{offset:02X}, not \
                 0x{PRICE_OFFSET:02X}"
            )));
        }
    }
    let price_ram = w(rom, buy + 4)?;
    let shift = w(rom, sell + 4)?;
    if shift & 0xFFC0 != 0xE240 || shift & 0x0007 != 0 {
        return Err(fail(format!(
            "0x{:06X}: the sell price is not adjusted by an `lsr.w` (found 0x{shift:04X})",
            sell + 4
        )));
    }
    let count = (shift >> 9) & 7;
    let places = if count == 0 { 8 } else { count };
    let divisor = 1u32 << places;
    let rules = PriceRules {
        price_offset: format!("0x{PRICE_OFFSET:02X}"),
        price_bytes: PRICE_BYTES,
        encoding: "binary",
        price_ram: ram(price_ram),
        buy: BuyRule {
            rom_offset: hex6(buy),
            rule: "the item record's price word, spent unchanged",
            affordability: "sub.l against Current_Money; a negative result refuses the sale",
        },
        sell: SellRule {
            rom_offset: hex6(sell),
            rule: format!("the same word divided by {divisor}, rounding down"),
            divisor,
            arithmetic: format!("lsr.w #{places}"),
        },
        stock: StockRule {
            unlimited: true,
            note: "the buy list is re-read from ShopInventories, which is ROM, on every visit, \
                 and the purchase path writes only the inventory slot and Current_Money. \
                 Nothing anywhere decrements a shop.",
        },
    };
    Ok((rules, divisor))
}

/// `sell_price`: the buy word divided down.
pub fn sell_price(buy: u16, divisor: u32) -> u32 {
    u32::from(buy) / divisor
}

/// The inn rate table, the bill, and what a night restores.
fn inn_rules(rom: &[u8]) -> Result<(InnRules, usize), PackError> {
    let at = site(rom, INN_RATES, "InnRates")?;
    let table = l(rom, at + 2)? as usize;
    expect(rom, at + 6, 0x1038, "move.b ($FFFFECD1).w, d0")?;
    let index_ram = w(rom, at + 8)?;
    expect(rom, at + 10, 0xD040, "add.w d0, d0")?;
    expect(rom, at + 12, 0x43F1, "lea (a1,d0.w), a1")?;
    expect(rom, at + 18, 0x1629, "move.b d16(a1), d3")?;
    let rate_offset = w(rom, at + 20)?;

    let multiply = site(rom, INN_PARTY_MULTIPLY, "InnPartyMultiply")?;
    let party_ram = l(rom, multiply + 2)?;
    expect(rom, multiply + 6, 0x31C3, "move.w d3, (total).w")?;
    let total_ram = w(rom, multiply + 8)?;
    expect(rom, multiply + 10, 0x11D1, "move.b (a1), (variant).w")?;

    let event = site(rom, REST_EVENT, "RestEvent")?;
    let rules = InnRules {
        table: hex6(table),
        entry_bytes: 2,
        rate_offset: format!("0x{rate_offset:02X}"),
        variant_offset: "0x00",
        index_ram: ram(index_ram),
        party_count_ram: format!("0x{party_ram:08X}"),
        total_ram: ram(total_ram),
        rom_offset: hex6(at),
        cost: InnCostRule {
            formula: "rate * party_slots",
            party_slots: format!(
                "CalcWinIDAndCharNum counts entries in Current_Party_Slots up to the \
                 {MAX_PARTY}-slot terminator; a dead member still counts"
            ),
            max_party: MAX_PARTY,
        },
        restores: recovery(rom)?,
        scripted_rest: ScriptedRestRule {
            rom_offset: hex6(event),
            selector: format!("0x{:04X}", w(rom, event + 2)?),
            note: "one selector runs an event instead of an ordinary night, and only while \
                 both of its gate flags are clear",
        },
    };
    Ok((rules, table))
}

fn recovery_field(offset: u16) -> String {
    RECOVERY_FIELDS
        .iter()
        .find(|(at, _)| *at == offset)
        .map_or_else(|| format!("0x{offset:02X}"), |(_, name)| (*name).to_owned())
}

/// A copy's field name: the eight skill-use slots are curr/max byte pairs
/// from `$6A`, checked before the flat table.
fn copied_field(offset: u16) -> String {
    if (0x6A..0x6A + SKILL_SLOTS * 2).contains(&offset) {
        let (slot, half) = ((offset - 0x6A) / 2, (offset - 0x6A) % 2);
        let field = if half == 0 {
            "curr_skill_uses"
        } else {
            "max_skill_uses"
        };
        return format!("{field}[{slot}]");
    }
    recovery_field(offset)
}

/// `DoCharRecovery`, walked to its `rts`: the writes a night makes.
fn recovery(rom: &[u8]) -> Result<RecoveryRules, PackError> {
    let start = sites(rom, RECOVER_HP, "RecoverHp")?[3];
    let mut writes = Vec::new();
    let mut at = start;
    loop {
        let opcode = w(rom, at)?;
        if opcode == 0x4E75 {
            break;
        }
        let (first, second) = (w(rom, at + 2)?, w(rom, at + 4)?);
        let write = match opcode {
            0x3168 | 0x1168 => RecoveryWrite {
                field: copied_field(second),
                offset: format!("0x{second:02X}"),
                bytes: if opcode == 0x3168 { 2 } else { 1 },
                from: Some(copied_field(first)),
                value: None,
            },
            0x117C => RecoveryWrite {
                field: recovery_field(second),
                offset: format!("0x{second:02X}"),
                bytes: 1,
                from: None,
                value: Some(first),
            },
            _ => {
                return Err(fail(format!(
                    "0x{at:06X}: unexpected opcode 0x{opcode:04X} in DoCharRecovery"
                )));
            }
        };
        writes.push(write);
        at += 6;
        if at - start > 0x80 {
            return Err(fail(format!("0x{start:06X}: DoCharRecovery does not end")));
        }
    }
    Ok(RecoveryRules {
        routine: hex6(start),
        per_character: writes,
        applies_to: "every occupied party slot, then the three vehicles",
    })
}

/// The portrait groups and the greeting selector, their sizes proven: the
/// second group ends where the inn rate table begins.
/// [`presentation`]'s rules, and the tables it found.
struct Presentation {
    rules: PresentationRules,
    pointers: usize,
    art: [Vec<u32>; 2],
    greetings: usize,
}

fn presentation(rom: &[u8], rates: usize) -> Result<Presentation, PackError> {
    let at = site(rom, PORTRAIT_GROUPS, "PortraitGroups")?;
    let pointers = l(rom, at + 2)? as usize;
    expect(rom, at + 8, 0x1038, "move.b ($FFFFECD0).w, d0")?;
    expect(rom, at + 12, 0x0C00, "cmpi.b #group, d0")?;
    let alternate = w(rom, at + 14)?;
    let groups = [l(rom, pointers)? as usize, l(rom, pointers + 4)? as usize];
    if groups[0] != pointers + 8 {
        return Err(fail(format!(
            "the first portrait group is at 0x{:06X}, not immediately after the two pointers \
             at 0x{:06X}",
            groups[0],
            pointers + 8
        )));
    }
    let bounds = [groups[1], rates];
    if (0..2).any(|i| bounds[i] < groups[i] + 4) {
        return Err(fail("the portrait groups do not run in table order".into()));
    }
    let mut art: [Vec<u32>; 2] = [Vec::new(), Vec::new()];
    let mut listed = Vec::new();
    for i in 0..2 {
        let count = (bounds[i] - groups[i]) / 4;
        art[i] = (0..count)
            .map(|n| l(rom, groups[i] + n * 4))
            .collect::<Result<_, _>>()?;
        listed.push(PortraitGroupRule {
            group: i,
            rom_offset: hex6(groups[i]),
            count,
            art: art[i].iter().map(|a| format!("0x{a:06X}")).collect(),
        });
    }
    let selector = site(rom, GREETING_SELECTOR, "GreetingSelector")?;
    let greetings = l(rom, selector + 2)? as usize;
    let rules = PresentationRules {
        portraits: PortraitRules {
            pointers: hex6(pointers),
            rom_offset: hex6(at),
            groups: listed,
            alternate_group_uses: i64::from(alternate) - 1,
            note: format!(
                "the selector's high byte picks the group, except that group \
                 {alternate} reads group {}'s portraits; the low byte indexes within it",
                i64::from(alternate) - 1
            ),
        },
        greetings: GreetingRules {
            table: hex6(greetings),
            rom_offset: hex6(selector),
            entry_bytes: 2,
            note: "one word per shop: the high byte picks which of two greeting texts is used \
                 and the low byte picks the noun fragment naming the shop's trade. Inns \
                 ignore it and use their rate entry's high byte instead. The fragments are \
                 window text, not dialogue tree entries -- talking to a shopkeeper never \
                 runs the tree.",
        },
    };
    Ok(Presentation {
        rules,
        pointers,
        art,
        greetings,
    })
}

/// `read_flow`: every rule `shops.json` depends on, with the counter scan
/// held to the location table it walks.
pub fn read_flow(rom: &Rom) -> Result<Flow, PackError> {
    let data = rom.bytes();
    let (interaction, table, stride) = counter_scan(data)?;
    if table != tables::LOCATIONS_START {
        return Err(fail(format!(
            "the counter scan walks 0x{table:06X}, but the location table is decoded at \
             0x{:06X}",
            tables::LOCATIONS_START
        )));
    }
    if stride != tables::LOCATION_ENTRY_BYTES {
        return Err(fail(format!(
            "the counter scan steps {stride} bytes; the location table is decoded with {}-byte \
             entries",
            tables::LOCATION_ENTRY_BYTES
        )));
    }
    let (prices, sell_divisor) = prices(data)?;
    let (inn, inn_table) = inn_rules(data)?;
    let Presentation {
        rules: presentation,
        pointers: portrait_pointers,
        art: portrait_groups,
        greetings: greetings_table,
    } = presentation(data, inn_table)?;
    let groups = SHOP_GROUPS
        .iter()
        .map(|(id, name)| (id.to_string(), *name))
        .collect();
    let rules = FlowRules {
        interaction,
        prices,
        inn,
        presentation,
        groups,
    };
    Ok(Flow {
        rules,
        sell_divisor,
        inn_table,
        greetings_table,
        portrait_pointers,
        portrait_groups,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_slot_copy_names_its_slot_and_half() {
        assert_eq!(copied_field(0x0E), "curr_hp");
        assert_eq!(copied_field(0x6A), "curr_skill_uses[0]");
        assert_eq!(copied_field(0x6B), "max_skill_uses[0]");
        assert_eq!(copied_field(0x79), "max_skill_uses[7]");
        assert_eq!(copied_field(0x7A), "0x7A");
        assert_eq!(recovery_field(0x6B), "max_skill_uses");
    }

    #[test]
    fn the_scan_stride_is_the_first_addq_to_a0() {
        let mut rom = vec![0u8; 0x40];
        rom[0x0A..0x0C].copy_from_slice(&0x5048u16.to_be_bytes());
        assert_eq!(scan_stride(&rom, 0).unwrap(), 8);
        rom[0x04..0x06].copy_from_slice(&0x5848u16.to_be_bytes());
        assert_eq!(scan_stride(&rom, 0).unwrap(), 4);
        assert!(scan_stride(&[0u8; 0x40], 0).is_err());
    }

    #[test]
    fn a_sale_pays_the_word_divided_down() {
        assert_eq!(sell_price(21, 2), 10);
        assert_eq!(sell_price(0, 2), 0);
    }
}

#[cfg(test)]
mod retirement;
