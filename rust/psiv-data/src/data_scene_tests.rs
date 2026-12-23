use super::*;

#[test]
fn data_scene_program_round_trips_json_including_slice_ops() {
    let program = DataSceneProgram {
        format_version: DATA_SCENE_FORMAT_VERSION,
        name: "Spike_TestScene".to_owned(),
        event_id: 0x0008,
        target_map: Some(0x0020),
        ops: vec![
            DataSceneOp::PlaySound { id: 0xE2 },
            DataSceneOp::WriteActorMapChunks {
                actor: DataActorRef::PartyMember { slot: 0 },
                chunks: vec![
                    DataActorChunkWrite {
                        dx: 0,
                        dy: 0,
                        chunk_id: 0x42,
                    },
                    DataActorChunkWrite {
                        dx: 0,
                        dy: 32,
                        chunk_id: 0x44,
                    },
                ],
            },
            DataSceneOp::WaitFrames { frames: 17 },
            DataSceneOp::SkipUnlessMap {
                maps: vec![0x0020],
                skip: 1,
            },
            DataSceneOp::SetFlag {
                flag: DataFlag {
                    bank: DataFlagBank::Temp,
                    id: 0,
                },
                value: true,
            },
            DataSceneOp::SetModFlag {
                key: "story:intro".to_owned(),
                value: true,
            },
            DataSceneOp::AddModVar {
                key: "story:visits".to_owned(),
                delta: 1,
            },
            DataSceneOp::End,
        ],
    };
    let json = program.to_json().expect("serialize");
    let parsed = DataSceneProgram::from_json(&json).expect("deserialize");
    assert_eq!(parsed, program);
}

#[test]
fn unknown_fields_unknown_ops_and_bad_envelope_fail_closed() {
    let unknown_top = r#"{
        "format_version": 1,
        "name": "Bad",
        "event_id": 1,
        "extra_field": true,
        "ops": [{"op": "end"}]
    }"#;
    assert!(matches!(
        DataSceneProgram::from_json(unknown_top),
        Err(DataSceneError::Json(_))
    ));

    let unknown_op = r#"{
        "format_version": 1,
        "name": "Bad",
        "event_id": 1,
        "ops": [{"op": "not_a_real_op"}]
    }"#;
    assert!(matches!(
        DataSceneProgram::from_json(unknown_op),
        Err(DataSceneError::Json(_))
    ));

    let unknown_operand = r#"{
        "format_version": 1,
        "name": "Bad",
        "event_id": 1,
        "ops": [{"op": "wait", "ticks": 4, "bogus": 9}]
    }"#;
    assert!(matches!(
        DataSceneProgram::from_json(unknown_operand),
        Err(DataSceneError::Json(_))
    ));

    let bad_version = r#"{
        "format_version": 99,
        "name": "Bad",
        "event_id": 1,
        "ops": [{"op": "end"}]
    }"#;
    assert!(matches!(
        DataSceneProgram::from_json(bad_version),
        Err(DataSceneError::UnsupportedFormatVersion {
            found: 99,
            expected: 1
        })
    ));

    let empty_name = r#"{
        "format_version": 1,
        "name": "   ",
        "event_id": 1,
        "ops": [{"op": "end"}]
    }"#;
    assert_eq!(
        DataSceneProgram::from_json(empty_name),
        Err(DataSceneError::EmptyName)
    );
}
