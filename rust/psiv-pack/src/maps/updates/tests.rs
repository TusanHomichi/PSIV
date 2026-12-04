use super::*;

#[test]
fn a_rom_without_the_dispatcher_is_refused() {
    let error = dispatch_table(&[0; 64]).unwrap_err();
    assert!(error.0.contains("occurs 0 times"), "{}", error.0);
}

#[test]
fn only_a_whole_dispatcher_counts_wherever_the_image_ends() {
    const WHOLE: [u8; 14] = [
        0x43, 0xF9, 0, 0, 0, 0, 0x4E, 0xB1, 0x00, 0x00, 0x66, 0x02, 0x60, 0x00,
    ];
    let absent = |rom: &[u8]| {
        let error = dispatch_table(rom).unwrap_err();
        assert!(error.0.contains("occurs 0 times"), "{}", error.0);
    };
    absent(&[]);
    // Every incomplete suffix, at the very end of the image.
    for length in 1..WHOLE.len() {
        absent(&WHOLE[..length]);
        absent(&[&[0; 8], &WHOLE[..length]].concat());
    }
    // A complete one at the last offset is found: the table it names, at
    // 0, then fails for not being one.
    let error = dispatch_table(&WHOLE).unwrap_err();
    assert!(!error.0.contains("occurs"), "{}", error.0);
    let error = dispatch_table(&[&[0; 8], &WHOLE[..]].concat()).unwrap_err();
    assert!(!error.0.contains("occurs"), "{}", error.0);
}

#[test]
fn a_no_update_routine_must_be_the_no_op() {
    assert_eq!(
        program(&[], &NO_OP, 0, 0).unwrap(),
        Json::object().with("kind", "noop")
    );
    let error = program(&[], &[0x4E, 0x75], 0, 0x3A).unwrap_err();
    assert!(error.0.contains("no longer a no-op"), "{}", error.0);
}

#[test]
fn flags_take_the_last_id_and_a_clear_routine_lists_no_chests() {
    let code = [
        0x10, 0x3C, 0x00, 0x01, 0x10, 0x3C, 0x00, 0x02, 0x10, 0x3C, 0x00, 0x03,
    ];
    let flags = |index| program(&[], &code, 0, index).unwrap();
    assert_eq!(
        flags(0x33),
        Json::object()
            .with("kind", "flags")
            .with("chests", vec![1u16, 2])
            .with("flag", 3u16)
            .with("clear_chest", false)
    );
    assert_eq!(
        flags(0x38),
        Json::object()
            .with("kind", "flags")
            .with("chests", Vec::<u16>::new())
            .with("flag", 3u16)
            .with("clear_chest", true)
    );
}

#[test]
fn a_camera_routine_needs_exactly_two_shifts() {
    // asr.l #2,d0 and asr.l #3,d0.
    let code = [0xE4, 0x80, 0xE6, 0x80];
    assert_eq!(
        program(&[], &code, 0, 0x25).unwrap(),
        Json::object()
            .with("kind", "camera")
            .with("foreground", true)
            .with("x_shift", 2u16)
            .with("y_shift", 3u16)
    );
    assert!(program(&[], &code[..2], 0, 5).is_err());
}

#[test]
fn frames_read_each_step_and_refuse_a_table_off_the_rom() {
    let rom = [0, 1, 0, 2, 0, 3, 0, 4];
    let rows = frames(&rom, 0, &[(0, 5), (2, 6)], 2, 4).unwrap();
    assert_eq!(
        rows,
        [
            Json::Array(vec![write(5, 1), write(6, 2)]),
            Json::Array(vec![write(5, 3), write(6, 4)]),
        ]
    );
    assert!(frames(&rom, 0, &[(0, 5)], 5, 2).is_err());
    assert!(frames(&rom, 0, &[], 1, 2).is_err());
}

#[test]
fn a_reunion_gate_is_a_bypass_and_others_are_gates() {
    // move.w #$DA,d0 / jsr event test / bne, then move.b #4,d0 / jsr chest
    // test / beq, with padding so the scan reaches both.
    let code = [
        0x30, 0x3C, 0x00, 0xDA, 0x4E, 0xB9, 0x00, 0x05, 0x76, 0x24, 0x66, 0x00, 0x10, 0x3C, 0x00,
        0x04, 0x4E, 0xB9, 0x00, 0x05, 0x76, 0x2E, 0x67, 0x00, 0x4E, 0x75, 0x4E, 0x75,
    ];
    let (found, bypass) = gates(&code, 0).unwrap();
    assert_eq!(bypass, Some(0xDA));
    assert_eq!(
        found,
        [Json::object()
            .with("bank", "chest")
            .with("flag", 4u16)
            .with("set", true)]
    );
}
