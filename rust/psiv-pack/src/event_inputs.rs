//! What the event census (`psiv-check event-census`) reads from the decoded
//! US retail ROM: every real map's event-slot list and the parameters of its
//! `Interaction_GetEvent` areas, and every `$F6` event reference in the
//! dialogue trees.

use crate::dialogue::trees::dialogue_event_refs;
use crate::map_symbols::MAP_SYMBOLS;
use crate::{PackError, Rom};

/// The `InteractionRoutines` index of `Interaction_GetEvent`: an area whose
/// routine byte is this fires `Interaction_EventIndexes[parameter]`.
const INTERACTION_GET_EVENT: u8 = 2;

/// One real map's event inputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapEvents {
    /// The map's `FieldMapPtrs` symbol.
    pub symbol: &'static str,
    /// Its `$FF`-terminated `RunEventsJmpTbl` slot list, in ROM order.
    pub event_ids: Vec<u16>,
    /// Byte 9 of each interaction area whose routine is
    /// `Interaction_GetEvent`, in ROM order.
    pub interaction_params: Vec<u8>,
}

/// One `$F6` control in a dialogue entry: the event its big-endian operand
/// names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialogueEvent {
    /// The `Event_Index` value after the `$F6`.
    pub value: u16,
    /// The dialogue tree.
    pub tree: usize,
    /// The entry within the tree.
    pub entry: usize,
}

/// Everything [`extract`] reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventInputs {
    /// Every real map, in `FieldMapPtrs` order.
    pub maps: Vec<MapEvents>,
    /// Every `$F6` reference, tree by tree, entry by entry.
    pub dialogue_events: Vec<DialogueEvent>,
}

/// The real maps' event and interaction lists and the dialogue `$F6` refs.
pub fn extract(rom: &Rom) -> Result<EventInputs, PackError> {
    let maps = rom
        .maps()?
        .real()
        .map(|record| MapEvents {
            symbol: MAP_SYMBOLS[record.id],
            event_ids: record.events.ids.clone(),
            interaction_params: record
                .interaction_areas
                .entries
                .iter()
                .filter(|entry| entry.record.interaction_type == INTERACTION_GET_EVENT)
                .map(|entry| entry.record.parameter)
                .collect(),
        })
        .collect();
    let dialogue_events = dialogue_event_refs(rom.bytes(), rom.decodes())?
        .into_iter()
        .map(|(value, tree, entry)| DialogueEvent { value, tree, entry })
        .collect();
    Ok(EventInputs {
        maps,
        dialogue_events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retail_event_inputs_extract_all_maps_and_dialogue_f6_refs() {
        let Some(rom) = crate::test_support::retail_rom("event-inputs retail check") else {
            return;
        };
        let inputs = extract(&rom).expect("extract event inputs");
        assert_eq!(inputs.maps.len(), 361);
        for expected in [0x62, 0x7D, 0x88, 0x8F] {
            assert!(
                inputs
                    .dialogue_events
                    .iter()
                    .any(|event| event.value == expected),
                "missing dialogue $F6 event 0x{expected:02X}"
            );
        }
    }
}
