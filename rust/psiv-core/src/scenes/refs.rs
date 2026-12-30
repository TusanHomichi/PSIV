//! What a scene's ops name outside the scene: the maps it loads, the battles
//! it starts, the dialogue trees it reads and the map chunks it writes.
//!
//! Read off the compiled ops, never the Rust source, so a helper `fn`, a
//! shared `const` slice or a builder such as `platform(...)` is seen exactly
//! as the runner sees it. [`SceneRefs::add`] names every [`SceneOp`] variant,
//! with no wildcard arm: a variant added later does not compile until it says
//! whether it refers to any of these.

use crate::scene::{ActorRef, SceneOp};
use crate::scenes::FlightLeg;

/// The outside references of one op list, each in op order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SceneRefs {
    /// [`SceneOp::LoadMap`]'s map.
    pub maps: Vec<u16>,
    /// [`SceneOp::LoadFlightMap`]'s table. It names no map: the flight table
    /// keys its row by the current map or the chosen world at run time.
    pub flight_legs: Vec<FlightLeg>,
    /// [`SceneOp::StartBattle`]'s event battle index.
    pub battles: Vec<u16>,
    /// [`SceneOp::SetDialogueTree`]'s ROM address.
    pub dialogue_trees: Vec<u32>,
    /// Every `(chunk x, chunk y, chunk id)` of every [`SceneOp::WriteMapChunks`].
    pub map_chunk_writes: Vec<(u32, u32, u16)>,
    /// Every `(actor, pixel x offset, pixel y offset, chunk id)` of every
    /// [`SceneOp::WriteActorMapChunks`].
    pub actor_chunk_writes: Vec<(ActorRef, i32, i32, u16)>,
}

impl SceneRefs {
    /// The references of `ops`, in op order.
    #[must_use]
    pub fn of(ops: &[SceneOp]) -> Self {
        let mut refs = Self::default();
        for op in ops {
            refs.add(op);
        }
        refs
    }

    /// Record what `op` refers to.
    pub fn add(&mut self, op: &SceneOp) {
        match op {
            SceneOp::LoadMap { map, .. } => self.maps.push(*map),
            SceneOp::LoadFlightMap { leg } => self.flight_legs.push(*leg),
            SceneOp::StartBattle(index) => self.battles.push(*index),
            SceneOp::SetDialogueTree(rom_addr) => self.dialogue_trees.push(*rom_addr),
            SceneOp::WriteMapChunks { chunks } => {
                self.map_chunk_writes.extend(chunks.iter().copied());
            }
            SceneOp::WriteActorMapChunks { actor, chunks } => self
                .actor_chunk_writes
                .extend(chunks.iter().map(|&(x, y, chunk)| (*actor, x, y, chunk))),
            SceneOp::FlightPlanet
            | SceneOp::FlightPan
            | SceneOp::TakeMapTransition
            | SceneOp::MoveActor { .. }
            | SceneOp::FaceOppositeOf { .. }
            | SceneOp::PlaceActor { .. }
            | SceneOp::SetActorDest { .. }
            | SceneOp::MoveObjectStatic { .. }
            | SceneOp::SwapCharSlots { .. }
            | SceneOp::ReloadMapPalette
            | SceneOp::RestoreMapChunks { .. }
            | SceneOp::ReplaceMapLayout { .. }
            | SceneOp::CopyChunkDefinition { .. }
            | SceneOp::InitVramAndCram
            | SceneOp::Return(_)
            | SceneOp::BranchDialogueEnd { .. }
            | SceneOp::BranchIfActorGreater { .. }
            | SceneOp::BranchIfActorCoord { .. }
            | SceneOp::BranchIfSavedDialogueByte { .. }
            | SceneOp::SetActorAnimation { .. }
            | SceneOp::DriftNpcs { .. }
            | SceneOp::LoadPalette { .. }
            | SceneOp::LoadArt { .. }
            | SceneOp::SetCameraPos { .. }
            | SceneOp::LoadTitleImage { .. }
            | SceneOp::SetTextColour { .. }
            | SceneOp::DrawTextToPlane { .. }
            | SceneOp::IntroTextFadeUp
            | SceneOp::IntroTextFadeDown
            | SceneOp::Face { .. }
            | SceneOp::RunDialogue { .. }
            | SceneOp::RunDialogueResume
            | SceneOp::RunDialogueResumeWithWindow(_)
            | SceneOp::SetFlag { .. }
            | SceneOp::ModState(_)
            | SceneOp::LearnTechnique { .. }
            | SceneOp::JoinParty { .. }
            | SceneOp::RemovePartyMember { .. }
            | SceneOp::SetParty { .. }
            | SceneOp::SavePartySlots
            | SceneOp::RestorePartySlots
            | SceneOp::RestorePartyHp { .. }
            | SceneOp::ConfigureCharacter { .. }
            | SceneOp::SetCharacterEquipment { .. }
            | SceneOp::ClearCharacterStatus { .. }
            | SceneOp::DespawnNpc { .. }
            | SceneOp::RunObjectRoutine { .. }
            | SceneOp::SetObjectRoutine { .. }
            | SceneOp::SetNpcDialogue { .. }
            | SceneOp::PanCamera { .. }
            | SceneOp::MoveActorTo { .. }
            | SceneOp::MoveActorToActor { .. }
            | SceneOp::MoveActorToActorAxis { .. }
            | SceneOp::MoveActorOffset { .. }
            | SceneOp::MoveActorCommand { .. }
            | SceneOp::OverlapCharacters
            | SceneOp::PlacePartyY { .. }
            | SceneOp::AlignVehicleBoarding { .. }
            | SceneOp::PromoteNpcToChar { .. }
            | SceneOp::AddMoney { .. }
            | SceneOp::SubtractMoney { .. }
            | SceneOp::BranchIfMoneyBelow { .. }
            | SceneOp::BranchIfInventoryFull { .. }
            | SceneOp::BranchOnRngLow2 { .. }
            | SceneOp::SetFollowMode(_)
            | SceneOp::SetStepOffset(_)
            | SceneOp::PlaySound(_)
            | SceneOp::PlayMusicIfSavedDifferent { .. }
            | SceneOp::SetSavedMusic(_)
            | SceneOp::FadeIn
            | SceneOp::FadeOut
            | SceneOp::SetRenderSpritesInCutscene(_)
            | SceneOp::WaitFrames(_)
            | SceneOp::Wait(_)
            | SceneOp::WaitMainUpdates(_)
            | SceneOp::WaitForActor { .. }
            | SceneOp::WaitForStart
            | SceneOp::BranchFlag { .. }
            | SceneOp::BranchChoice { .. }
            | SceneOp::BranchIfAligned { .. }
            | SceneOp::BranchIfVehicle { .. }
            | SceneOp::CopyCharSlot { .. }
            | SceneOp::SetArtTile { .. }
            | SceneOp::SetVehicleIndex { .. }
            | SceneOp::PanelCreate(_)
            | SceneOp::PanelDestroyLast
            | SceneOp::PanelDestroyAll
            | SceneOp::DmaPlanes
            | SceneOp::CreateFieldObject { .. }
            | SceneOp::CreateEclipseTorch(_)
            | SceneOp::StepFieldObject { .. }
            | SceneOp::StepObjectAlongFacing { .. }
            | SceneOp::ObjectAnimation { .. }
            | SceneOp::Presentation(_)
            | SceneOp::RemoveItem { .. }
            | SceneOp::AddItem { .. }
            | SceneOp::SetMapLoadFlags { .. }
            | SceneOp::RecoverStats
            | SceneOp::MarkGameCleared
            | SceneOp::DestinationMenu { .. }
            | SceneOp::CommitDestination
            | SceneOp::SetWorldIndex { .. }
            | SceneOp::SkipUnlessMap { .. }
            | SceneOp::SkipOps { .. }
            | SceneOp::ToggleFlag { .. }
            | SceneOp::BranchIfPartyMember { .. }
            | SceneOp::FaceParty { .. }
            | SceneOp::SetCharacterSkill { .. }
            | SceneOp::Ride(_)
            | SceneOp::FifthCharacter(_)
            | SceneOp::Guild(_)
            | SceneOp::JobBoard(_)
            | SceneOp::Item(_)
            | SceneOp::Rocky(_)
            | SceneOp::GetOff(_)
            | SceneOp::Wreckage(_)
            | SceneOp::Object(_)
            | SceneOp::SetDialogueTreeById(_)
            | SceneOp::Jump(_)
            | SceneOp::End => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::SceneRefs;
    use crate::scene::{ActorRef, SceneOp};
    use crate::scenes::vahal_common::{PlatformRow, platform};
    use crate::scenes::{FlightLeg, SCENE_METADATA, SCENES};

    const CLOSED: &[(u32, u32, u16)] = &[(12, 9, 0x16), (13, 9, 0x16)];

    /// Every way an op list can hold a chunk slice is read: a literal, a
    /// borrowed `const`, an owned `Vec`. (The Python reader this replaces had
    /// to be taught each spelling; the compiled ops have none.)
    #[test]
    fn every_reference_is_read_in_op_order_whatever_builds_its_slice() {
        let ops = [
            SceneOp::LoadMap {
                map: 0x15F,
                prev_map: 1,
                start_x: 0,
                start_y: 0,
                facing: crate::Direction::Down,
                align: 0,
                clear_load_flags: 0,
            },
            SceneOp::StartBattle(8),
            SceneOp::SetDialogueTree(0x1E_99F0),
            SceneOp::WriteMapChunks {
                chunks: Cow::Borrowed(&[(1, 2, 0x03)]),
            },
            SceneOp::WriteMapChunks {
                chunks: Cow::Borrowed(CLOSED),
            },
            SceneOp::WriteMapChunks {
                chunks: Cow::Owned(vec![(4, 5, 0x06), (7, 8, 0x09)]),
            },
            SceneOp::WriteActorMapChunks {
                actor: ActorRef::PartyMember(0),
                chunks: Cow::Borrowed(&[(-16, 0, 0x38)]),
            },
            SceneOp::LoadFlightMap {
                leg: FlightLeg::Return,
            },
            SceneOp::StartBattle(9),
            SceneOp::End,
        ];
        assert_eq!(
            SceneRefs::of(&ops),
            SceneRefs {
                maps: vec![0x15F],
                flight_legs: vec![FlightLeg::Return],
                battles: vec![8, 9],
                dialogue_trees: vec![0x1E_99F0],
                map_chunk_writes: vec![
                    (1, 2, 0x03),
                    (12, 9, 0x16),
                    (13, 9, 0x16),
                    (4, 5, 0x06),
                    (7, 8, 0x09),
                ],
                actor_chunk_writes: vec![(ActorRef::PartyMember(0), -16, 0, 0x38)],
            }
        );
        // Negative control: an op dropped from the list drops its reference.
        let mut fewer = ops.to_vec();
        fewer.remove(1);
        assert_eq!(SceneRefs::of(&fewer).battles, [9]);
    }

    /// The moving platforms' builder writes each row's start and end pairs
    /// from its arguments; every one is read, so the chunk atlas guard
    /// (`rust/psiv-pack/tests/scene_chunk_atlas.rs`) sees them all.
    #[test]
    fn a_builder_s_writes_are_read_from_its_arguments() {
        let row = |start, end| PlatformRow {
            object: (0, 0),
            start,
            ride: (0x0200, 16),
            end,
        };
        let ops = platform(
            3,
            0,
            row(&[(1, 2, 3), (2, 2, 4)], &[(1, 3, 5), (2, 3, 6)]),
            row(&[(1, 3, 7), (2, 3, 8)], &[(1, 2, 9), (2, 2, 10)]),
        );
        // Op order: both starts (one per flag state), then both ends.
        assert_eq!(
            SceneRefs::of(&ops).map_chunk_writes,
            [
                (1, 2, 3),
                (2, 2, 4),
                (1, 3, 7),
                (2, 3, 8),
                (1, 3, 5),
                (2, 3, 6),
                (1, 2, 9),
                (2, 2, 10)
            ]
        );
    }

    /// `SCENE_METADATA` is `SCENES`, entry for entry: one macro writes both
    /// from one list, so a scene cannot be registered without its module and
    /// static, and no two registered statics or scene names repeat.
    #[test]
    fn the_metadata_is_the_registry_in_order() {
        assert_eq!(SCENE_METADATA.len(), SCENES.len());
        for (meta, scene) in SCENE_METADATA.iter().zip(SCENES) {
            assert_eq!(meta.scene, scene, "{}::{}", meta.module, meta.symbol);
        }
        let mut statics: Vec<_> = SCENE_METADATA
            .iter()
            .map(|meta| (meta.module, meta.symbol))
            .collect();
        statics.sort_unstable();
        statics.dedup();
        assert_eq!(statics.len(), SCENES.len(), "a static is registered twice");
        let mut names: Vec<_> = SCENES.iter().map(|scene| scene.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), SCENES.len(), "two scenes share a name");
        let post_zio: Vec<_> = SCENE_METADATA
            .iter()
            .filter(|meta| meta.module == "post_zio_cutscenes")
            .map(|meta| meta.symbol)
            .collect();
        assert_eq!(post_zio[2..4], ["SPACESHIP_SABOTAGE", "CRASH_LANDING"]);
        let late = SCENE_METADATA
            .iter()
            .find(|meta| meta.symbol == "FINDING_AIR_CASTLE")
            .unwrap();
        assert_eq!(late.module, "dezo_campaign_late");
    }
}
