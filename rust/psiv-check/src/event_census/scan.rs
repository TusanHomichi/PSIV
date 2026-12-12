//! The derivation: every event the US image can fire, and how. The module
//! documentation of [`super`] says how each source is read.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use psiv_pack::event_inputs::EventInputs;
use psiv_pack::game_start::run_events_jmp_tbl;
use psiv_pack::m68k;

use super::{CallForm, Census, Event, Labels, Shape, Site, Source};

/// `Event_Index` (`$FFFFECA8`) as an absolute-short operand.
const EVENT_INDEX_OPERAND: [u8; 2] = [0xEC, 0xA8];
/// `Event_Index` as an absolute-long operand, which no code may use.
const EVENT_INDEX_LONG: [u8; 4] = [0xFF, 0xFF, 0xEC, 0xA8];
/// Everything the 68000 executes (and every event body) lies below this.
pub const CODE_END: usize = 0x80000;
/// `EventPtrs` and its entry count.
pub const EVENT_PTRS: usize = 0x05A2B4;
pub const EVENT_COUNT: usize = 161;
/// `CutscenePtrs` and its entry count.
pub const CUTSCENE_PTRS: usize = 0x05A580;
pub const CUTSCENE_COUNT: usize = 34;
/// The `Event_Index` bit that selects `CutscenePtrs`.
pub const CUTSCENE_BIT: u16 = 0x8000;
/// `InteractionRoutines`, whose entry 2 is `Interaction_GetEvent`.
const INTERACTION_ROUTINES: usize = 0x058836;
const INTERACTION_GET_EVENT: usize = 0x058A4C;
/// The words of `Interaction_EventIndexes`.
pub const INTERACTION_TABLE_WORDS: usize = 32;
/// `Interaction_GetEvent` after its `lea (abs).l, a0`: `andi.w #$FF, d4`,
/// `add.w d4, d4`, `move.w (a0,d4.w), d4`, `move.w d4, Event_Index.w`.
const INTERACTION_GET_EVENT_SHAPE: [u16; 7] =
    [0x0244, 0x00FF, 0xD844, 0x3830, 0x4000, 0x31C4, 0xECA8];
/// `RunEventsJmpTbl`'s `bra.w` entries.
pub const TRIGGER_SLOTS: u16 = 128;
/// How far past the last trigger routine's start an immediate still counts
/// as inside it.
const LAST_TRIGGER_SPAN: usize = 0x40;
/// A routine whose first word is `rts` does nothing when fired.
const NULL_RTS: u16 = 0x4E75;
/// The census has only ever counted calls below this as chains from inside
/// an event; a call at or above it must be named in [`DIRECT_SITES`].
const CHAIN_SITES_END: usize = 0x7B000;

/// Immediate `Event_Index` writers that are not `RunEventsJmpTbl` routines.
pub const OTHER_SITES: [(usize, &str); 7] = [
    (0x043792, "Title_StartOption: Start on the title screen"),
    (
        0x056088,
        "field input: A, B or C while on a vehicle (`loc_56084`)",
    ),
    (
        0x05C14E,
        "ItemAction_LandRover: the ITEM menu boards the Land Rover",
    ),
    (
        0x05C174,
        "ItemAction_IceDigger: the ITEM menu boards the Ice Digger",
    ),
    (
        0x05C19A,
        "ItemAction_Hydrofoil: the ITEM menu boards the Hydrofoil",
    ),
    (0x05C1B6, "ItemAction_Pennant: ITEM menu, Chaz's house only"),
    (
        0x05C1D2,
        "ItemAction_WoodCarvin: ITEM menu, Chaz's house only",
    ),
];
/// Register writers, by operand address: `(address, opcode word, what)`.
pub const REGISTER_WRITERS: [(usize, u16, &str); 2] = [
    (
        0x058A5E,
        0x31C4,
        "Interaction_GetEvent: `move.w d4, Event_Index`",
    ),
    (
        0x058CAA,
        0x31C0,
        "GetEventFromDialogue: `move.w d0, Event_Index`",
    ),
];
/// Direct-call sites outside any event body.
pub const DIRECT_SITES: [(usize, &str); 2] = [
    (
        0x066190,
        "the Aiedo shop/inn routine (`Event_GirlsSneakingOut`, `ps4.asm` shop code)",
    ),
    (
        0x064C44,
        "the ship-arrival routine's tail jump to `Cutscene_Rykros`",
    ),
];

fn named(sites: &[(usize, &'static str)], at: usize) -> Option<&'static str> {
    sites
        .iter()
        .find(|&&(site, _)| site == at)
        .map(|&(_, what)| what)
}

fn w16(rom: &[u8], at: usize) -> Result<u16, String> {
    m68k::w(rom, at).map_err(|error| error.to_string())
}

fn s16(rom: &[u8], at: usize) -> Result<i16, String> {
    m68k::sw(rom, at).map_err(|error| error.to_string())
}

fn w32(rom: &[u8], at: usize) -> Result<usize, String> {
    m68k::l_usize(rom, at).map_err(|error| error.to_string())
}

/// `at + displacement`, or None for a target before the image.
fn displaced(at: usize, displacement: i64) -> Option<usize> {
    usize::try_from(at as i64 + displacement).ok()
}

/// Every start of `pattern` in `bytes`.
fn occurrences<'a>(bytes: &'a [u8], pattern: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    bytes
        .windows(pattern.len())
        .enumerate()
        .filter(move |(_, window)| *window == pattern)
        .map(|(at, _)| at)
}

/// The routine `event` dispatches to, read from `EventPtrs` or `CutscenePtrs`.
pub fn routine_for(rom: &[u8], event: u16) -> Result<usize, String> {
    if event & CUTSCENE_BIT != 0 {
        w32(rom, CUTSCENE_PTRS + 4 * usize::from(event & 0x7FFF))
    } else {
        w32(rom, EVENT_PTRS + 4 * usize::from(event))
    }
}

/// `EventPtrs` and `CutscenePtrs`, entry by entry.
fn pointer_tables(rom: &[u8]) -> Result<(Vec<usize>, Vec<usize>), String> {
    let events = (0..EVENT_COUNT)
        .map(|i| w32(rom, EVENT_PTRS + 4 * i))
        .collect::<Result<Vec<_>, _>>()?;
    let cutscenes = (0..CUTSCENE_COUNT)
        .map(|i| w32(rom, CUTSCENE_PTRS + 4 * i))
        .collect::<Result<Vec<_>, _>>()?;
    if cutscenes[0] != events[0] {
        return Err("CutscenePtrs[0] is not EventPtrs[0]: wrong table address".to_owned());
    }
    Ok((events, cutscenes))
}

/// Every `$ECA8` operand below [`CODE_END`], classified by the instruction
/// before it. Anything but a known write or read shape is an error naming
/// its address, and so is any long-form operand.
pub fn event_index_sites(rom: &[u8]) -> Result<Vec<Site>, String> {
    let code = &rom[..CODE_END.min(rom.len())];
    let mut sites = Vec::new();
    for at in occurrences(code, &EVENT_INDEX_OPERAND) {
        if at % 2 == 1 {
            continue;
        }
        let word_before = |back: usize| match at.checked_sub(back) {
            Some(from) => w16(rom, from).map(Some),
            None => Ok(None),
        };
        let (before, opcode) = (word_before(2)?, word_before(4)?);
        let register = REGISTER_WRITERS
            .iter()
            .any(|&(site, writer, _)| site == at && before == Some(writer));
        let shape = if opcode == Some(0x31FC) {
            Shape::Immediate(before.unwrap_or_default())
        } else if register {
            Shape::Register
        } else if before == Some(0x3038) || (opcode == Some(0x0838) && before == Some(0x0007)) {
            Shape::Read
        } else {
            let context: String = rom[at.saturating_sub(6)..at + 2]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            return Err(format!(
                "${at:06X}: an `Event_Index` operand ({context}) that is not a known write or \
                 read shape; classify it before the census can be trusted"
            ));
        };
        sites.push(Site { at, shape });
    }
    if let Some(at) = occurrences(code, &EVENT_INDEX_LONG).next() {
        return Err(format!("${at:06X}: a long-form `Event_Index` operand"));
    }
    Ok(sites)
}

/// Where each `RunEventsJmpTbl` slot's routine starts: the table as
/// `psiv-pack`'s game-start chain locates it, each entry a `bra.w`.
pub fn trigger_starts(rom: &[u8]) -> Result<Vec<usize>, String> {
    let table = run_events_jmp_tbl(rom).map_err(|error| error.0)?;
    (0..usize::from(TRIGGER_SLOTS))
        .map(|slot| {
            m68k::bra_target(rom, table + 4 * slot)
                .map_err(|error| format!("RunEventsJmpTbl slot {slot}: {error}"))
        })
        .collect()
}

/// `Interaction_EventIndexes`, located by `Interaction_GetEvent`'s own `lea`.
pub fn interaction_table(rom: &[u8]) -> Result<Vec<u16>, String> {
    let routine = INTERACTION_ROUTINES + 2 * 2;
    if INTERACTION_ROUTINES + usize::from(w16(rom, routine)?) != INTERACTION_GET_EVENT {
        return Err("InteractionRoutines[2] is not Interaction_GetEvent".to_owned());
    }
    if w16(rom, INTERACTION_GET_EVENT)? != 0x41F9 {
        return Err("Interaction_GetEvent does not start with `lea (abs).l, a0`".to_owned());
    }
    let table = w32(rom, INTERACTION_GET_EVENT + 2)?;
    for (i, &word) in INTERACTION_GET_EVENT_SHAPE.iter().enumerate() {
        if w16(rom, INTERACTION_GET_EVENT + 6 + 2 * i)? != word {
            return Err("Interaction_GetEvent is not `table[d4] -> Event_Index`".to_owned());
        }
    }
    (0..INTERACTION_TABLE_WORDS)
        .map(|i| w16(rom, table + 2 * i))
        .collect()
}

/// `(site, callee event, form)` for every call below [`CODE_END`] that lands
/// on the start of a routine in `targets`.
pub fn direct_calls(
    rom: &[u8],
    targets: &HashMap<usize, u16>,
) -> Result<Vec<(usize, u16, CallForm)>, String> {
    let mut found = Vec::new();
    for at in (0..CODE_END - 6).step_by(2) {
        let op = w16(rom, at)?;
        let pc_relative = || -> Result<Option<usize>, String> {
            Ok(displaced(at + 2, i64::from(s16(rom, at + 2)?)))
        };
        let (target, form) = match op {
            0x4EB9 | 0x4EF9 => (Some(w32(rom, at + 2)?), CallForm::Absolute),
            0x4EBA | 0x4EFA => (pc_relative()?, CallForm::PcRelative),
            _ if op & 0xFE00 == 0x6000 => {
                let displacement = op & 0xFF;
                let target = match displacement {
                    0 => pc_relative()?,
                    1..0x80 => Some(at + 2 + usize::from(displacement)),
                    _ => None,
                };
                (target, CallForm::Branch)
            }
            _ => (None, CallForm::Branch),
        };
        if let Some(&callee) = target.and_then(|target| targets.get(&target)) {
            found.push((at, callee, form));
        }
    }
    Ok(found)
}

/// Event index -> clone label, from the disassembly's `EventPtrs` and
/// `CutscenePtrs` lists: navigation only (the clone has no authority).
pub fn labels(disassembly: &str) -> Labels {
    let mut found = BTreeMap::new();
    let (mut list, mut next) = (None, 0u16);
    for line in disassembly.split('\n') {
        if line.starts_with("EventPtrs:") {
            (list, next) = (Some(0), 0);
        } else if line.starts_with("CutscenePtrs:") {
            (list, next) = (Some(CUTSCENE_BIT), 0);
        } else if list.is_some()
            && (line.starts_with("FieldRoutine") || line.starts_with("Cutscene_"))
        {
            list = None;
        }
        if let (Some(base), Some(label)) = (list, dc_l_operand(line)) {
            found.insert(base | next, label.to_owned());
            next += 1;
        }
    }
    found
}

/// The symbol a `dc.l` line names: optional indentation, `dc.l`, at least
/// one blank, then a word of letters, digits and underscores.
fn dc_l_operand(line: &str) -> Option<&str> {
    let after = line.trim_start().strip_prefix("dc.l")?;
    let operand = after.trim_start();
    if operand.len() == after.len() {
        return None;
    }
    let end = operand
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(operand.len());
    (end > 0).then(|| &operand[..end])
}

/// The census of `rom` (the image to scan, which tests may patch), with the
/// map and dialogue `inputs` read from the retail ROM and `labels` from the
/// disassembly. An error names the first site the census cannot classify.
pub fn build(rom: &[u8], inputs: &EventInputs, labels: &Labels) -> Result<Census, String> {
    let (events_tbl, cutscenes_tbl) = pointer_tables(rom)?;
    let mut found = Found {
        rom,
        labels,
        events: BTreeMap::new(),
    };

    let sites = event_index_sites(rom)?;
    let starts = trigger_starts(rom)?;
    let mut slot_maps: BTreeMap<u16, Vec<&'static str>> = BTreeMap::new();
    for map in &inputs.maps {
        for &slot in &map.event_ids {
            slot_maps.entry(slot).or_default().push(map.symbol);
        }
    }
    let lowest = starts.iter().copied().min().unwrap_or_default();
    let highest = starts.iter().copied().max().unwrap_or_default() + LAST_TRIGGER_SPAN;
    for site in &sites {
        let (at, Shape::Immediate(value)) = (site.at, site.shape) else {
            continue;
        };
        if (lowest..highest).contains(&at) {
            let routine = starts.iter().copied().filter(|&start| start <= at).max();
            let used: Vec<u16> = (0..TRIGGER_SLOTS)
                .filter(|&slot| Some(starts[usize::from(slot)]) == routine)
                .filter(|slot| slot_maps.contains_key(slot))
                .collect();
            if !used.is_empty() {
                let maps: BTreeSet<&'static str> = used
                    .iter()
                    .flat_map(|slot| slot_maps[slot].iter().copied())
                    .collect();
                found.event(value)?.push(Source::Trigger {
                    slots: used,
                    maps: maps.into_iter().collect(),
                });
            }
        } else if let Some(what) = named(&OTHER_SITES, at) {
            found.event(value)?.push(Source::Other { what });
        } else {
            return Err(format!(
                "${at:06X}: unclassified `Event_Index` immediate write 0X{value:X}"
            ));
        }
    }
    let unreferenced_slots = (0..TRIGGER_SLOTS)
        .filter(|slot| !slot_maps.contains_key(slot))
        .collect();

    let table = interaction_table(rom)?;
    for map in &inputs.maps {
        for &param in &map.interaction_params {
            let Some(&value) = table.get(usize::from(param)) else {
                return Err(format!(
                    "{}: interaction parameter 0X{param:X} is off the table",
                    map.symbol
                ));
            };
            if value != 0 {
                found.event(value)?.push(Source::Interaction {
                    slot: param,
                    map: map.symbol,
                });
            }
        }
    }
    let mut dialogue: BTreeMap<u16, Vec<(usize, usize)>> = BTreeMap::new();
    for reference in &inputs.dialogue_events {
        dialogue
            .entry(reference.value)
            .or_default()
            .push((reference.tree, reference.entry));
    }
    for (value, places) in dialogue {
        found.event(value)?.push(Source::Dialogue { places });
    }

    let mut targets: HashMap<usize, u16> = HashMap::new();
    let indexed = (0u16..)
        .zip(&events_tbl)
        .chain((CUTSCENE_BIT..).zip(&cutscenes_tbl));
    for (index, &routine) in indexed {
        if w16(rom, routine)? != NULL_RTS {
            targets.entry(routine).or_insert(index);
        }
    }
    let bounds: BTreeSet<usize> = targets.keys().copied().chain([CODE_END]).collect();
    let next_bound = |after: usize| bounds.range(after + 1..).next().copied();
    for (site, callee, form) in direct_calls(rom, &targets)? {
        let start = routine_for(rom, callee)?;
        if next_bound(start).is_some_and(|end| (start..end).contains(&site)) {
            continue; // a routine looping to its own start
        }
        let owner = targets.keys().copied().filter(|&s| s <= site).max();
        let end = owner.and_then(next_bound).unwrap_or(CODE_END);
        match owner {
            Some(owner) if (owner..end).contains(&site) && site < CHAIN_SITES_END => {
                found.event(callee)?.push(Source::Chain {
                    caller: targets[&owner],
                    site,
                    form,
                });
            }
            _ => match named(&DIRECT_SITES, site) {
                Some(what) => found.event(callee)?.push(Source::Direct { what }),
                None => {
                    return Err(format!(
                        "${site:06X}: an unclassified direct call to event 0X{callee:X}"
                    ));
                }
            },
        }
    }
    Ok(Census {
        events: found.events,
        unreferenced_slots,
        sites,
    })
}

/// The events [`build`] has found so far.
struct Found<'a> {
    rom: &'a [u8],
    labels: &'a Labels,
    events: BTreeMap<u16, Event>,
}

impl Found<'_> {
    /// The sources of `index`, which is added (its routine read from the
    /// pointer tables) the first time it is found.
    fn event(&mut self, index: u16) -> Result<&mut Vec<Source>, String> {
        let event = match self.events.entry(index) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let routine = routine_for(self.rom, index)?;
                entry.insert(Event {
                    index,
                    label: self.labels.get(&index).cloned().unwrap_or_default(),
                    routine,
                    null: w16(self.rom, routine)? == NULL_RTS,
                    sources: Vec::new(),
                })
            }
        };
        Ok(&mut event.sources)
    }
}
