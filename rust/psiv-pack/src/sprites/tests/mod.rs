//! Sprite retirement checks (#556). Inputs and expected images stay local.

use super::{compose::*, field::*, objects::*, records::*};
use crate::test_support::cached_retail;
use std::sync::OnceLock;

mod contracts;
mod retail;
mod source;

pub(crate) struct Retail {
    pub rom: &'static crate::Rom,
    pub routines: &'static [FieldObjectRoutine],
    pub party: Vec<PartySprite>,
}

pub(crate) fn retail() -> Option<&'static Retail> {
    static RETAIL: OnceLock<Option<Retail>> = OnceLock::new();
    cached_retail(&RETAIL, "sprite tests", |rom| {
        let routines = rom.field_object_routines().unwrap();
        let party = party_sprites(rom.bytes(), routines).unwrap();
        Retail {
            rom,
            routines,
            party,
        }
    })
}
