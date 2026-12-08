//! `psiv-pack event-inputs`: extract real-map event/interaction tables and
//! `$F6` dialogue event references directly from the US retail ROM.

use crate::decode::Decodes;
use crate::dialogue::trees::dialogue_event_refs;
use crate::json::Json;
use crate::map_symbols::MAP_SYMBOLS;
use crate::maps::extract_maps;
use crate::{PackError, Rom};

/// Extract real map event/interaction parameter lists and dialogue `$F6` event refs.
pub fn extract(rom: &Rom) -> Result<Json, PackError> {
    let decodes = Decodes::new(rom.bytes());
    let extracted = extract_maps(rom.bytes(), &decodes)?;
    let maps: Vec<Json> = extracted
        .real()
        .map(|record| {
            let interaction_params: Vec<u8> = record
                .interaction_areas
                .entries
                .iter()
                .filter(|entry| entry.record.interaction_type == 2)
                .map(|entry| entry.record.parameter)
                .collect();
            Json::object()
                .with("symbol", MAP_SYMBOLS[record.id])
                .with("event_ids", record.events.ids.clone())
                .with("interaction_params", interaction_params)
        })
        .collect();
    let dialogue_events: Vec<Json> = dialogue_event_refs(rom.bytes(), &decodes)?
        .into_iter()
        .map(|(value, tree, entry)| {
            Json::object()
                .with("value", value)
                .with("tree", tree)
                .with("entry", entry)
        })
        .collect();
    Ok(Json::object()
        .with("maps", maps)
        .with("dialogue_events", dialogue_events))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn retail_event_inputs_extract_all_maps_and_dialogue_f6_refs() {
        let Some(rom) = crate::test_support::retail_rom("event-inputs retail check") else {
            return;
        };
        let doc = extract(&rom).expect("extract event inputs");
        let Json::Array(maps) = doc.at(&["maps"]).expect("maps") else {
            panic!("maps must be an array");
        };
        assert_eq!(maps.len(), 361);
        let Json::Array(refs) = doc.at(&["dialogue_events"]).expect("dialogue_events") else {
            panic!("dialogue_events must be an array");
        };
        let values: BTreeSet<i128> = refs
            .iter()
            .filter_map(|item| {
                item.at(&["value"]).ok().and_then(|v| match v {
                    Json::Int(n) => Some(*n),
                    _ => None,
                })
            })
            .collect();
        for expected in [0x62, 0x7D, 0x88, 0x8F] {
            assert!(
                values.contains(&expected),
                "missing dialogue $F6 event 0x{expected:02X}"
            );
        }
    }
}
