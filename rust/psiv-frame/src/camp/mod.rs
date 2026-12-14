//! Field menu pages built from the runtime's CampView. The menu owns no
//! input, page lifetime or save state. Its art and the ordinary field
//! window art share a single ordered list of blits.
mod abilities;
mod chrome;
mod draw;
mod equipment;
mod layout;
mod loot;
mod order;
mod places;
mod shop;
mod status;

use crate::surface::Sheet;
use crate::window::Quad;
pub use chrome::CampChrome;
pub use places::{BoardQuads, DestinationPicture, DestinationState, job_board_visible};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Tier-1 browse geometry for inventory and target pages. The tape only
/// decoded the empty ITEM branch; these child surfaces keep live inventory
/// usable while leaving that documented gap explicit: the cartridge's own
/// windows are #403.
const ITEM_LIST: layout::CellRect = layout::CellRect::new(14, 2, 24, 20);
const ITEM_TARGET: layout::CellRect = layout::CellRect::new(18, 6, 18, 10);

struct DrawList {
    quads: Vec<Quad>,
    portrait: Option<Quad>,
    /// The first quad belonging to each window, in stacking order.
    windows: Vec<(layout::CellRect, usize)>,
}

/// STATUS uses each character's own portrait, when supplied by the pack.
/// All other window and font art is shared with the counter and field menus.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CampMenu {
    portraits: BTreeMap<u8, Arc<Sheet>>,
}

impl CampMenu {
    pub fn set_portrait(&mut self, id: u8, image: Sheet) {
        self.portraits.insert(id, Arc::new(image));
    }
}
