use super::*;
use crate::json::dumps;

#[test]
fn charsets_hold_their_directives() {
    assert_eq!(window_charset().size(), 71);
    assert_eq!(dialogue_charset().size(), 78);
    assert_eq!(window_charset().glyph(57), Some('a'));
    assert_eq!(dialogue_charset().glyph(27), Some('a'));
    assert_eq!(window_charset().glyph(0x56), Some('\u{B7}'));
    assert_eq!(dialogue_charset().glyph(0x56), None);
    assert!(charset("klingon").is_err());
}

#[test]
fn strings_keep_every_segment() {
    // "Hi" $FC "!" $F2 $03 $07 (load_sound 7) $F4 $05 (portrait 5) $FD
    let data = [0x08, 0x23, 0xFC, 0x3A, 0xF2, 0x03, 0x07, 0xF4, 0x05, 0xFD];
    let decoded = decode_string(&data, DIALOGUE, 1).unwrap();
    let text = dumps(&decoded, true);
    assert!(text.contains("\"text\": \"Hi\\n!\\n\""), "{text}");
    assert!(text.contains("\"action\": \"load_sound\""), "{text}");
    assert!(text.contains("\"portrait_id\": 5"), "{text}");
    assert!(!text.contains("portrait_location"), "{text}");
    assert!(
        text.contains("\"raw_hex\": \"0823fc3af20307f405fd\""),
        "{text}"
    );
    let talk = dumps(
        &decode_string(&[0xF4, 0x05, 0x01], DIALOGUE, 2).unwrap(),
        true,
    );
    assert!(talk.contains("\"portrait_location\": 1"), "{talk}");
}

#[test]
fn strings_refuse_what_python_refuses() {
    assert!(decode_string(&[0x60], DIALOGUE, 1).is_err(), "not a glyph");
    assert!(
        decode_string(&[0xF2], DIALOGUE, 1).is_err(),
        "no action byte"
    );
    assert!(
        decode_string(&[0xF2, 0x0D], DIALOGUE, 1).is_err(),
        "grand cross action"
    );
    assert!(
        decode_string(&[0xF5, 0x00], DIALOGUE, 1).is_err(),
        "short operands"
    );
    assert!(decode_name(&[0x01, 0xF0], WINDOW).is_err());
    assert_eq!(
        decode_name(&[0x03, 0x40, 0x39, 0x52], WINDOW).unwrap(),
        "Chaz"
    );
}

#[test]
fn terminated_blocks_and_alignment() {
    let entries = split_terminated(&[1, 0xFF, 0xFF, 2, 0xFF], 0xFF).unwrap();
    assert_eq!(
        entries,
        vec![(0, &[1u8][..]), (2, &[][..]), (3, &[2u8][..])]
    );
    assert!(split_terminated(&[1, 0xFF, 2], 0xFF).is_err());
    assert_eq!(trim_tree_alignment(&[1, 0xFF], "t").unwrap().1, 0);
    assert_eq!(
        trim_tree_alignment(&[1, 0xFF, 0], "t").unwrap(),
        (&[1u8, 0xFF][..], 1)
    );
    assert!(trim_tree_alignment(&[1, 0xFF, 0, 0], "t").is_err());
}

#[test]
fn a_wrong_image_fails_its_signatures() {
    let error = extract_names(&vec![0; 0x2AC0DE]).unwrap_err();
    assert!(
        error
            .0
            .starts_with("Name table signatures do not match: (character names)")
    );
}
