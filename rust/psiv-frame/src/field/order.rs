//! Field sprites retain the drawing order of the original Godot client.
//! The moving platform (`$124`) draws at z 4 and other actors at z 5. Within
//! a tier, sort first by feet Y and then by allocation order. This describes
//! client presentation. The cartridge VDP has separate priority rules.

use std::cmp::{Ordering, Reverse};
use std::collections::BTreeMap;

use psiv_core::PARTY_SLOTS;

use super::temporary::{ACTOR_Z_INDEX, MOVING_PLATFORM_Z_INDEX};
use super::{FieldObject, FieldSprite};
use crate::frame::Rect;

/// Godot `z_index` tier for a field object in `psiv-godot`'s `Field` tree.
///
/// `$124` moving platforms ride at `z_index = 4` ([`MOVING_PLATFORM_Z_INDEX`]),
/// strictly below ordinary field actors at `z_index = 5` ([`ACTOR_Z_INDEX`]).
#[must_use]
pub const fn z_index(object: FieldObject) -> i32 {
    match object {
        FieldObject::TemporaryPlatform(_) => MOVING_PLATFORM_Z_INDEX,
        FieldObject::Leader
        | FieldObject::Follower(_)
        | FieldObject::Vehicle
        | FieldObject::Object(_)
        | FieldObject::RewrittenObject(_)
        | FieldObject::EclipseTorch(_)
        | FieldObject::Temporary(_) => ACTOR_Z_INDEX,
    }
}

/// The bottom of the sprite in screen space, including across vertical seams.
#[must_use]
pub const fn feet_y(rect: Rect) -> i64 {
    rect.y as i64 + rect.height as i64
}

/// Equal-height tie order retained across draws and map changes.
///
/// The leader and vehicle start in that order. Rebuilding the map appends
/// its NPCs in slot order. Adding a follower moves the leader to the end.
/// Temporary actors obtain a persistent slot rank on their first draw.
/// Without an observed rank, the order of a tie remains unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSpriteOrder {
    leader: u64,
    vehicle: u64,
    followers: [Option<u64>; PARTY_SLOTS - 1],
    npcs: Option<u64>,
    temporary_nodes: BTreeMap<usize, u64>,
    next: u64,
}

impl FieldObject {
    /// These kinds share a slot even if an actor changes art or z-index.
    pub(super) fn temporary_slot(self) -> Option<usize> {
        match self {
            Self::RewrittenObject(slot)
            | Self::EclipseTorch(slot)
            | Self::Temporary(slot)
            | Self::TemporaryPlatform(slot) => Some(slot),
            Self::Leader | Self::Follower(_) | Self::Vehicle | Self::Object(_) => None,
        }
    }
}

impl Default for FieldSpriteOrder {
    fn default() -> Self {
        Self {
            leader: 0,
            vehicle: 1,
            followers: [None; PARTY_SLOTS - 1],
            npcs: None,
            temporary_nodes: BTreeMap::new(),
            next: 2,
        }
    }
}

impl FieldSpriteOrder {
    /// Records a map NPC node rebuild (`Field::load_map_visuals`): every map
    /// object is freed and re-appended at the end of `Field`'s children in
    /// ascending slot order without moving party, vehicle, follower or
    /// `temporary_nodes` children.
    pub fn rebuild_npcs(&mut self) {
        self.npcs = Some(self.next);
        self.next += 1;
    }

    /// Allocate new follower slots and move the leader after each addition.
    pub fn sync_followers(&mut self, member_count: usize) {
        let follower_count = member_count.saturating_sub(1).min(self.followers.len());
        for slot in &mut self.followers[..follower_count] {
            if slot.is_none() {
                *slot = Some(self.next);
                self.next += 1;
                self.leader = self.next;
                self.next += 1;
            }
        }
    }

    /// Preserve the first draw rank across map rebuilds and role changes.
    pub fn ensure_temporary_node(&mut self, slot: usize) {
        self.temporary_nodes.entry(slot).or_insert_with(|| {
            let rank = self.next;
            self.next += 1;
            rank
        });
    }

    fn tree_key(&self, object: FieldObject) -> Option<(u64, usize)> {
        match object {
            FieldObject::Leader => Some((self.leader, 0)),
            FieldObject::Vehicle => Some((self.vehicle, 0)),
            FieldObject::Follower(slot) => {
                let idx = slot.checked_sub(1)?;
                let rank = (*self.followers.get(idx)?)?;
                Some((rank, 0))
            }
            FieldObject::Object(index) => Some((self.npcs?, index)),
            other => Some((*self.temporary_nodes.get(&other.temporary_slot()?)?, 0)),
        }
    }

    /// Proven back-to-front tie order between `a` and `b` within the same
    /// `z_index` tier at equal feet-Y under this observed tree history.
    #[must_use]
    pub fn compare_tie(&self, a: FieldObject, b: FieldObject) -> Option<Ordering> {
        compare_tie_with(a, b, Some(self))
    }
}

/// Proven back-to-front draw order between two field sprites in `psiv-godot`'s
/// `Field` tree (`y_sort_enabled = true`, `$124` platforms at `z_index = 4`,
/// other field sprites at `z_index = 5`).
///
/// Compares [`z_index`] tier first, then [`feet_y`] within the same tier, then
/// `Field` child order on equal feet-Y. Returns `Some(Ordering::Less)` when `a`
/// provably draws behind `b`, `Some(Ordering::Greater)` when `a` provably draws
/// in front of `b`, and `None` when the order cannot be proven (for example, an
/// equal feet-Y tie in the same `z_index` tier involving an unrecorded
/// `temporary_nodes` slot, a party/NPC tie without tree history, or two sprites
/// naming the same [`FieldObject`]).
#[must_use]
pub fn compare_sprites(
    a: &FieldSprite,
    b: &FieldSprite,
    order: Option<&FieldSpriteOrder>,
) -> Option<Ordering> {
    match z_index(a.object).cmp(&z_index(b.object)) {
        Ordering::Equal => match feet_y(a.rect).cmp(&feet_y(b.rect)) {
            Ordering::Equal => compare_tie_with(a.object, b.object, order),
            ordering => Some(ordering),
        },
        ordering => Some(ordering),
    }
}

fn compare_tie_with(
    a: FieldObject,
    b: FieldObject,
    order: Option<&FieldSpriteOrder>,
) -> Option<Ordering> {
    if a == b {
        return None;
    }
    if let Some(order) = order
        && let (Some(left), Some(right)) = (order.tree_key(a), order.tree_key(b))
    {
        return (left != right).then(|| left.cmp(&right));
    }
    invariant_tie_order(a, b)
}

/// Tie order at equal `z_index` and equal feet-Y that holds across every
/// creation/rebuild history of `psiv-godot`'s `Field` tree. Pairs whose order
/// depends on follower growth, map rebuilds, or dynamic `temporary_nodes`
/// allocation stay `None`.
fn invariant_tie_order(a: FieldObject, b: FieldObject) -> Option<Ordering> {
    use FieldObject::{
        EclipseTorch, Follower, Leader, Object, RewrittenObject, Temporary, TemporaryPlatform,
        Vehicle,
    };
    if a == b {
        return None;
    }
    match (a, b) {
        (Follower(left), Follower(right)) => Some(left.cmp(&right)),
        (Follower(_), Leader) => Some(Ordering::Less),
        (Leader, Follower(_)) => Some(Ordering::Greater),
        (Object(left), Object(right)) => Some(left.cmp(&right)),
        (Vehicle, Object(_)) => Some(Ordering::Less),
        (Object(_), Vehicle) => Some(Ordering::Greater),
        (RewrittenObject(_) | EclipseTorch(_) | Temporary(_) | TemporaryPlatform(_), _)
        | (_, RewrittenObject(_) | EclipseTorch(_) | Temporary(_) | TemporaryPlatform(_))
        | (Leader, Leader | Object(_) | Vehicle)
        | (Object(_) | Vehicle, Leader)
        | (Follower(_), Object(_) | Vehicle)
        | (Object(_) | Vehicle, Follower(_))
        | (Vehicle, Vehicle) => None,
    }
}

/// Indices of all drawn (`frame: Some(_)`) sprites in a reverse topological
/// order of [`compare_sprites`]: whenever `a` provably draws behind `b`, `b`
/// precedes `a`.
pub(crate) fn front_to_back_drawn(
    sprites: &[FieldSprite],
    order: Option<&FieldSpriteOrder>,
) -> Vec<usize> {
    let mut indices: Vec<usize> = sprites
        .iter()
        .enumerate()
        .filter_map(|(index, sprite)| sprite.frame.is_some().then_some(index))
        .collect();
    indices.sort_by_key(|&index| {
        (
            Reverse(z_index(sprites[index].object)),
            Reverse(feet_y(sprites[index].rect)),
        )
    });
    let mut start = 0;
    while start < indices.len() {
        let tier = (
            z_index(sprites[indices[start]].object),
            feet_y(sprites[indices[start]].rect),
        );
        let mut end = start + 1;
        while end < indices.len()
            && (
                z_index(sprites[indices[end]].object),
                feet_y(sprites[indices[end]].rect),
            ) == tier
        {
            end += 1;
        }
        if end - start > 1 {
            sort_equal_feet_front_to_back(&mut indices[start..end], sprites, order);
        }
        start = end;
    }
    indices
}

fn sort_equal_feet_front_to_back(
    group: &mut [usize],
    sprites: &[FieldSprite],
    order: Option<&FieldSpriteOrder>,
) {
    let len = group.len();
    let mut behind = vec![0usize; len];
    for (i, &left) in group.iter().enumerate() {
        for (j, &right) in group.iter().enumerate() {
            if i != j
                && compare_tie_with(sprites[left].object, sprites[right].object, order)
                    == Some(Ordering::Less)
            {
                behind[i] += 1;
            }
        }
    }
    let mut emitted = vec![false; len];
    let mut ordered = Vec::with_capacity(len);
    while let Some(pos) = (0..len).find(|&i| !emitted[i] && behind[i] == 0) {
        emitted[pos] = true;
        let front = group[pos];
        ordered.push(front);
        for (i, &candidate) in group.iter().enumerate() {
            if !emitted[i]
                && compare_tie_with(sprites[candidate].object, sprites[front].object, order)
                    == Some(Ordering::Less)
            {
                behind[i] -= 1;
            }
        }
    }
    for (&is_emitted, &index) in emitted.iter().zip(group.iter()) {
        if !is_emitted {
            ordered.push(index);
        }
    }
    group.copy_from_slice(&ordered);
}
