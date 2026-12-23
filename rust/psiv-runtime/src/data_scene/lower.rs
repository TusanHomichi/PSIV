//! Lowering from `psiv-data`'s serialized [`DataSceneOp`] DTOs into
//! `psiv-core`'s [`SceneOp`] representation.

use std::borrow::Cow;

use psiv_core::{
    ActorAnimation, ActorRef, Axis, CameraSubject, Cell, CharId, CoordCmp, DialogueId,
    DialogueSource, DialogueWindow, Direction, Flag, ModStateOp, ModVarCmp, MoneyTest, NpcDrift,
    SceneOp, SystemLine,
};
use psiv_data::{
    DataActorAnimation, DataActorChunkWrite, DataActorRef, DataAxis, DataCameraSubject, DataCell,
    DataChunkWrite, DataCoordCmp, DataDialogueSource, DataDialogueWindow, DataDirection, DataFlag,
    DataFlagBank, DataModVarCmp, DataMoneyTest, DataNpcDrift, DataSceneOp,
};

trait LowerField<Target> {
    fn lower(&self) -> Target;
}

macro_rules! impl_lower_copy {
    ($($ty:ty),* $(,)?) => {
        $(
            impl LowerField<$ty> for $ty {
                fn lower(&self) -> $ty {
                    *self
                }
            }
        )*
    };
}

impl_lower_copy!(u8, u16, u32, i32, i64, usize, bool);

impl LowerField<Cow<'static, str>> for String {
    fn lower(&self) -> Cow<'static, str> {
        Cow::Owned(self.clone())
    }
}

impl LowerField<CharId> for u8 {
    fn lower(&self) -> CharId {
        CharId(*self)
    }
}

impl LowerField<[Option<CharId>; 5]> for [Option<u8>; 5] {
    fn lower(&self) -> [Option<CharId>; 5] {
        self.map(|id| id.map(CharId))
    }
}

macro_rules! impl_lower_enums {
    ($(
        $(#[$emeta:meta])*
        enum $data:ident => $core:ident {
            $( $(#[$vmeta:meta])* $var:ident ),* $(,)?
        }
    )*) => {
        $(
            impl LowerField<$core> for $data {
                fn lower(&self) -> $core {
                    match self {
                        $(
                            $data::$var => $core::$var,
                        )*
                    }
                }
            }
        )*
    };
}

psiv_data::for_each_data_scene_enum!(impl_lower_enums);

impl LowerField<Flag> for DataFlag {
    fn lower(&self) -> Flag {
        match self.bank {
            DataFlagBank::Event => Flag::event(self.id),
            DataFlagBank::Temp => Flag::temp(self.id),
            DataFlagBank::Town => Flag::town(self.id),
        }
    }
}

impl LowerField<ActorRef> for DataActorRef {
    fn lower(&self) -> ActorRef {
        match *self {
            DataActorRef::PartyMember { slot } => ActorRef::PartyMember(slot),
            DataActorRef::Npc { index } => ActorRef::Npc(index),
            DataActorRef::Character { id } => ActorRef::Character(CharId(id)),
        }
    }
}

impl LowerField<DialogueSource> for DataDialogueSource {
    fn lower(&self) -> DialogueSource {
        match *self {
            DataDialogueSource::Entry { id } => DialogueSource::Entry(DialogueId(id)),
            DataDialogueSource::NpcDialogueId { actor } => {
                DialogueSource::NpcDialogueId(actor.lower())
            }
            DataDialogueSource::CannotGetOff => DialogueSource::System(SystemLine::CannotGetOff),
        }
    }
}

impl LowerField<CameraSubject> for DataCameraSubject {
    fn lower(&self) -> CameraSubject {
        match *self {
            DataCameraSubject::At { x, y } => CameraSubject::At { x, y },
            DataCameraSubject::Actor { actor } => CameraSubject::Actor(actor.lower()),
            DataCameraSubject::ActorX { actor, y } => CameraSubject::ActorX {
                actor: actor.lower(),
                y,
            },
            DataCameraSubject::ActorShifted { actor, dx } => CameraSubject::ActorShifted {
                actor: actor.lower(),
                dx,
            },
        }
    }
}

impl LowerField<Cell> for DataCell {
    fn lower(&self) -> Cell {
        Cell::new(self.x, self.y)
    }
}

impl LowerField<ActorAnimation> for DataActorAnimation {
    fn lower(&self) -> ActorAnimation {
        ActorAnimation {
            word: self.word,
            index: self.index,
            duration: self.duration,
            durations: Cow::Owned(self.durations.clone()),
        }
    }
}

impl LowerField<Cow<'static, [u16]>> for Vec<u16> {
    fn lower(&self) -> Cow<'static, [u16]> {
        Cow::Owned(self.clone())
    }
}

impl LowerField<Cow<'static, [NpcDrift]>> for Vec<DataNpcDrift> {
    fn lower(&self) -> Cow<'static, [NpcDrift]> {
        Cow::Owned(
            self.iter()
                .map(|d| NpcDrift {
                    npc: d.npc,
                    step_x: d.step_x,
                    step_y: d.step_y,
                })
                .collect(),
        )
    }
}

impl LowerField<Cow<'static, [(u32, u32, u16)]>> for Vec<DataChunkWrite> {
    fn lower(&self) -> Cow<'static, [(u32, u32, u16)]> {
        Cow::Owned(self.iter().map(|c| (c.x, c.y, c.chunk_id)).collect())
    }
}

impl LowerField<Cow<'static, [(i32, i32, u16)]>> for Vec<DataActorChunkWrite> {
    fn lower(&self) -> Cow<'static, [(i32, i32, u16)]> {
        Cow::Owned(self.iter().map(|c| (c.dx, c.dy, c.chunk_id)).collect())
    }
}

macro_rules! impl_convert_op {
    (
        units {
            $( $(#[$umeta:meta])* $uvar:ident ),* $(,)?
        }
        tuples {
            $( $(#[$tmeta:meta])* $tvar:ident { $(#[$tfmeta:meta])* $tfield:ident : $tty:ty $(,)? } ),* $(,)?
        }
        structs {
            $( $(#[$smeta:meta])* $svar:ident { $( $(#[$sfmeta:meta])* $sfield:ident : $sty:ty ),* $(,)? } ),* $(,)?
        }
        mod_state {
            $( $(#[$mmeta:meta])* $mvar:ident => $mcore:ident { $( $(#[$mfmeta:meta])* $mfield:ident : $mty:ty ),* $(,)? } ),* $(,)?
        }
    ) => {
        pub(super) fn convert_op(op: &DataSceneOp) -> SceneOp {
            match op {
                $(
                    DataSceneOp::$uvar => SceneOp::$uvar,
                )*
                $(
                    DataSceneOp::$tvar { $tfield } => {
                        SceneOp::$tvar(LowerField::lower($tfield))
                    }
                )*
                $(
                    DataSceneOp::$svar { $($sfield),* } => SceneOp::$svar {
                        $($sfield: LowerField::lower($sfield),)*
                    },
                )*
                $(
                    DataSceneOp::$mvar { $($mfield),* } => SceneOp::ModState(Box::new(
                        ModStateOp::$mcore {
                            $($mfield: LowerField::lower($mfield),)*
                        }
                    )),
                )*
            }
        }
    };
}

psiv_data::for_each_data_scene_op!(impl_convert_op);

#[cfg(test)]
mod tests {
    use super::convert_op;
    use psiv_core::{
        ActorRef, Axis, CharId, CoordCmp, DialogueWindow, Direction, MoneyTest, NpcDrift, SceneOp,
    };
    use psiv_data::{
        DATA_SCENE_FORMAT_VERSION, DataActorChunkWrite, DataActorRef, DataAxis, DataChunkWrite,
        DataCoordCmp, DataDialogueWindow, DataDirection, DataMoneyTest, DataNpcDrift, DataSceneOp,
        DataSceneProgram,
    };
    use std::borrow::Cow;

    #[test]
    fn tuple_ops_keep_json_wire_format_and_lower_to_scene_op_tuples() {
        let cases = [
            (
                r#"{"op":"run_dialogue_resume_with_window","window":"cutscene5"}"#,
                SceneOp::RunDialogueResumeWithWindow(DialogueWindow::Cutscene5),
            ),
            (
                r#"{"op":"set_dialogue_tree","rom_addr":1966080}"#,
                SceneOp::SetDialogueTree(0x1E0000),
            ),
            (
                r#"{"op":"set_dialogue_tree_by_id","tree":2}"#,
                SceneOp::SetDialogueTreeById(2),
            ),
            (r#"{"op":"jump","to":7}"#, SceneOp::Jump(7)),
            (r#"{"op":"wait","ticks":4}"#, SceneOp::Wait(4)),
            (
                r#"{"op":"wait_frames","frames":12}"#,
                SceneOp::WaitFrames(12),
            ),
            (r#"{"op":"play_sound","id":226}"#, SceneOp::PlaySound(0xE2)),
            (
                r#"{"op":"set_saved_music","id":141}"#,
                SceneOp::SetSavedMusic(0x8D),
            ),
            (
                r#"{"op":"start_battle","index":16}"#,
                SceneOp::StartBattle(16),
            ),
            (
                r#"{"op":"set_follow_mode","bits":3}"#,
                SceneOp::SetFollowMode(3),
            ),
            (
                r#"{"op":"set_step_offset","value":2}"#,
                SceneOp::SetStepOffset(2),
            ),
            (
                r#"{"op":"set_render_sprites_in_cutscene","enabled":true}"#,
                SceneOp::SetRenderSpritesInCutscene(true),
            ),
            (r#"{"op":"panel_create","id":42}"#, SceneOp::PanelCreate(42)),
            (r#"{"op":"return","value":1}"#, SceneOp::Return(1)),
        ];
        for (json_op, expected_core) in cases {
            let doc = format!(
                r#"{{"format_version":{},"name":"TupleWire","event_id":1,"ops":[{json_op}]}}"#,
                DATA_SCENE_FORMAT_VERSION
            );
            let parsed = DataSceneProgram::from_json(&doc).expect("valid wire JSON");
            assert_eq!(convert_op(&parsed.ops[0]), expected_core, "{json_op}");
            let round_trip = parsed.to_json().expect("serialize");
            assert_eq!(DataSceneProgram::from_json(&round_trip).unwrap(), parsed);
        }
    }

    #[test]
    fn mixed_u8_char_id_cow_slices_and_mirror_enums_lower_faithfully() {
        assert_eq!(
            convert_op(&DataSceneOp::JoinParty { slot: 2, who: 5 }),
            SceneOp::JoinParty {
                slot: 2,
                who: CharId(5),
            }
        );
        assert_eq!(
            convert_op(&DataSceneOp::PromoteNpcToChar {
                npc: 1,
                char_id: 3,
                slot: 4,
                art_tile: 0x300,
                facing: DataDirection::Left,
            }),
            SceneOp::PromoteNpcToChar {
                npc: 1,
                char_id: CharId(3),
                slot: 4,
                art_tile: 0x300,
                facing: Direction::Left,
            }
        );
        assert_eq!(
            convert_op(&DataSceneOp::SetParty {
                slots: [Some(0), Some(1), None, Some(5), None],
            }),
            SceneOp::SetParty {
                slots: [
                    Some(CharId(0)),
                    Some(CharId(1)),
                    None,
                    Some(CharId(5)),
                    None,
                ],
            }
        );
        assert_eq!(
            convert_op(&DataSceneOp::AddItem { item: 0x1A }),
            SceneOp::AddItem { item: 0x1A }
        );
        assert_eq!(
            convert_op(&DataSceneOp::MoveActorCommand {
                actor: DataActorRef::Npc { index: 2 },
                command: 7,
                wait: true,
            }),
            SceneOp::MoveActorCommand {
                actor: ActorRef::Npc(2),
                command: 7,
                wait: true,
            }
        );
        assert_eq!(
            convert_op(&DataSceneOp::BranchIfActorCoord {
                actor: DataActorRef::PartyMember { slot: 0 },
                axis: DataAxis::Y,
                cmp: DataCoordCmp::AtLeast,
                value: 0x120,
                if_true: 3,
                if_false: 5,
            }),
            SceneOp::BranchIfActorCoord {
                actor: ActorRef::PartyMember(0),
                axis: Axis::Y,
                cmp: CoordCmp::AtLeast,
                value: 0x120,
                if_true: 3,
                if_false: 5,
            }
        );
        assert_eq!(
            convert_op(&DataSceneOp::BranchIfMoneyBelow {
                amount: 500,
                test: DataMoneyTest::SignOfDifference,
                if_below: 1,
                if_not: 2,
            }),
            SceneOp::BranchIfMoneyBelow {
                amount: 500,
                test: MoneyTest::SignOfDifference,
                if_below: 1,
                if_not: 2,
            }
        );
        assert_eq!(
            convert_op(&DataSceneOp::DriftNpcs {
                drifts: vec![DataNpcDrift {
                    npc: 0,
                    step_x: 0x10000,
                    step_y: -0x8000,
                }],
                frames: 8,
            }),
            SceneOp::DriftNpcs {
                drifts: Cow::Owned(vec![NpcDrift {
                    npc: 0,
                    step_x: 0x10000,
                    step_y: -0x8000,
                }]),
                frames: 8,
            }
        );
        assert_eq!(
            convert_op(&DataSceneOp::WriteActorMapChunks {
                actor: DataActorRef::Character { id: 1 },
                chunks: vec![DataActorChunkWrite {
                    dx: -16,
                    dy: 32,
                    chunk_id: 9,
                }],
            }),
            SceneOp::WriteActorMapChunks {
                actor: ActorRef::Character(CharId(1)),
                chunks: Cow::Owned(vec![(-16, 32, 9)]),
            }
        );
        assert_eq!(
            convert_op(&DataSceneOp::WriteMapChunks {
                chunks: vec![DataChunkWrite {
                    x: 4,
                    y: 7,
                    chunk_id: 0x5A,
                }],
            }),
            SceneOp::WriteMapChunks {
                chunks: Cow::Owned(vec![(4, 7, 0x5A)]),
            }
        );
        assert_eq!(
            convert_op(&DataSceneOp::RunDialogue {
                source: psiv_data::DataDialogueSource::CannotGetOff,
                window: DataDialogueWindow::Ending,
            }),
            SceneOp::RunDialogue {
                source: psiv_core::DialogueSource::System(psiv_core::SystemLine::CannotGetOff),
                window: DialogueWindow::Ending,
            }
        );
    }
}
