//! Unit proofs for the `#574` Dezo endgame palette-loop mechanics:
//! - multi-range `PaletteIncreaseTone` holds (`Event_ReFaze` `$071688` black +
//!   line 2; `Event_DeVarsDefeated` `$071772` & `Event_SaLewsDefeated` `$07183A`
//!   `MapLines` + line 2),
//! - brightening to `$0EEE` vs fading to `0x0000`,
//! - `PaletteSource::MapLines` into `Saved[0..32]` (`$0716EE`) and 40-frame
//!   `loc_58666` restoration (`$071708`/`$071808`/`$0718CC`),
//! - `Pal_VariableFadeToPal2` (`$05B26E`, mode 2) blocking until its retail
//!   completion condition (1 unchanged pass = 3 frames when already restored,
//!   or `(max_delta + 1) * 3` frames when darker words still have steps left).

use std::borrow::Cow;

use psiv_data::MapRecord;

use super::*;

fn map_with_palette(words: [u16; 64]) -> MapRecord {
    serde_json::from_value(serde_json::json!({
        "format_version": 1,
        "id": 246,
        "png": "maps/test.png",
        "dimensions": {
            "width_cells": 8,
            "height_cells": 8,
            "width_chunks": 4,
            "height_chunks": 4,
            "width_pixels": 128,
            "height_pixels": 128,
            "cell_pixels": 16
        },
        "collision": {
            "plane": "fg",
            "plane_byte": 0,
            "width_cells": 8,
            "height_cells": 8,
            "rows": vec![vec![0u8; 8]; 8]
        },
        "music": { "id": 0, "changes_music": false },
        "flags": { "poison": 0, "random_battles": 0, "town_teleport": 0, "dungeon_teleport_index": null },
        "dialogue_tree": 1,
        "warps": [],
        "npcs": [],
        "treasure_chests": [],
        "map_update_palette": words.to_vec()
    }))
    .expect("valid synthetic map record")
}

fn run_with_map(
    cram: &mut Cram,
    scene_op: &SceneOp,
    start: u16,
    frames: u16,
    palettes: &ScenePalettes,
    map: Option<&MapRecord>,
) -> (Option<u16>, Vec<[u16; 64]>) {
    let answered = cram.apply(scene_op, start, palettes, map, &mut 0);
    let mut trace = vec![cram.view().words];
    for k in 1..frames {
        cram.tick(start.wrapping_add(k), &mut 0);
        trace.push(cram.view().words);
    }
    (answered, trace)
}

/// `Event_DeVarsDefeated` (`$071772`/`$0717A8`) and `Event_SaLewsDefeated`
/// (`$07183A`/`$071870`): loop 1 holds lines 0–1 at `MapLines` and line 2 at
/// `Pal_Init_Line_3` while line 3 brightens to `$0EEE` white (never fading to
/// black); loop 2 releases lines 0–1 so they brighten to `$0EEE` too; the
/// 40-frame `loc_58666` restore brings all 64 words back to the saved palette.
#[test]
fn guardian_two_stage_brightening_and_restore_match_retail() {
    let palettes = hold_palettes();
    let held_line2: Vec<u16> = (0..16).map(|i| 0x0100 + i).collect();
    let mut initial = [0u16; 64];
    for (slot, word) in initial[..32].iter_mut().enumerate() {
        *word = 0x0246 + ((slot as u16 % 3) * 0x0200);
    }
    initial[32..48].copy_from_slice(&held_line2);
    for word in &mut initial[48..64] {
        *word = 0x0428;
    }
    let map = map_with_palette(initial);
    let mut cram = cram(initial, [0; 64]);

    // `$071762`: `SAVE_PALETTE`.
    let _ = cram.apply(
        &copy(
            PaletteSource::Buffer(PaletteBuffer::Live),
            PaletteBuffer::Saved,
            0,
            64,
        ),
        0,
        &palettes,
        Some(&map),
        &mut 0,
    );
    assert_eq!(*cram.saved(), initial);

    // Loop 1 (`$071772`): 40 frames holding lines 0–1 (`MapLines`) + line 2.
    let loop1 = op(PresentationOp::PaletteIncreaseTone {
        frames: 40,
        holds: Cow::Owned(vec![
            PaletteHold {
                source: PaletteSource::MapLines,
                destination_ram: 0xFFFF_FB00,
                words: 32,
            },
            HOLD,
        ]),
    });
    let (_, trace1) = run_with_map(&mut cram, &loop1, 0, 40, &palettes, Some(&map));
    for (k, frame) in trace1.iter().enumerate() {
        assert_eq!(
            frame[..32],
            initial[..32],
            "loop 1 frame {k} holds lines 0-1"
        );
        assert_eq!(
            frame[32..48],
            held_line2[..],
            "loop 1 frame {k} holds line 2"
        );
        assert_ne!(
            frame[48], 0x0000,
            "loop 1 brightens rather than fading to black"
        );
    }
    assert_eq!(trace1[0][48], 0x064A, "frame 0 steps $0428 -> $064A");
    assert_eq!(trace1[39][48..64], [0x0EEE; 16], "line 3 reaches white");
    assert!(!cram.running());

    // Loop 2 (`$0717A8`): 40 frames holding line 2 only; lines 0–1 brighten too.
    let loop2 = op(PresentationOp::PaletteIncreaseTone {
        frames: 40,
        holds: Cow::Owned(vec![HOLD]),
    });
    let (_, trace2) = run_with_map(&mut cram, &loop2, 40, 40, &palettes, Some(&map));
    for (k, frame) in trace2.iter().enumerate() {
        assert_eq!(
            frame[32..48],
            held_line2[..],
            "loop 2 frame {k} holds line 2"
        );
    }
    assert_eq!(trace2[0][0], 0x0468, "frame 40 steps line 0 $0246 -> $0468");
    assert_eq!(trace2[39][..32], [0x0EEE; 32], "lines 0-1 reach white");
    assert_eq!(trace2[39][48..64], [0x0EEE; 16], "line 3 stays white");

    // Restore (`$071808`): 40 frames of `loc_58666` back to `Saved`.
    let restore = op(PresentationOp::PaletteRestoreTone { frames: 40 });
    let (_, trace3) = run_with_map(&mut cram, &restore, 90, 40, &palettes, Some(&map));
    assert_eq!(
        trace3[39], initial,
        "all 64 words restore to the saved field palette"
    );
    assert!(!cram.running());
}

/// `Event_ReFaze` Megid branch (`$071688`, `$0716B8`, `$0716EE`, `$071708`,
/// `$07172C`): loop 1 holds lines 0–1 black (`Fill(0)`) + line 2 while line 3
/// brightens; loop 2 brightens lines 0–1 from black to white; `$0716EE` copies
/// `MapLines` into `Saved[0..32]`; `$071708` restores all 64 words to the map
/// palette; and `Pal_VariableFadeToPal2` (mode 2) spends 1 unchanged pass (3
/// frames) when already restored, or `(max_delta + 1) * 3` frames when words
/// are still darker than `Saved[0..32]`.
#[test]
fn refaze_megid_holds_map_copy_restore_and_variable_fade_completion() {
    let palettes = hold_palettes();
    let held_line2: Vec<u16> = (0..16).map(|i| 0x0100 + i).collect();
    let mut map_pal = [0u16; 64];
    map_pal[..32].fill(0x0246);
    map_pal[32..48].copy_from_slice(&held_line2);
    map_pal[48..64].fill(0x0642);
    let map = map_with_palette(map_pal);

    // State entering the Megid branch: lines 0–1 black (faded out at $0715DA
    // and saved black at $0715E8), lines 2–3 lit.
    let mut dark_field = map_pal;
    dark_field[..32].fill(0);
    let mut cram = cram(dark_field, dark_field);

    // `$071688`: loop 1 holds lines 0–1 black and line 2 at `Pal_Init_Line_3`.
    let loop1 = op(PresentationOp::PaletteIncreaseTone {
        frames: 40,
        holds: Cow::Owned(vec![
            PaletteHold {
                source: PaletteSource::Fill(0),
                destination_ram: 0xFFFF_FB00,
                words: 32,
            },
            HOLD,
        ]),
    });
    let (_, trace1) = run_with_map(&mut cram, &loop1, 0, 40, &palettes, Some(&map));
    for (k, frame) in trace1.iter().enumerate() {
        assert_eq!(
            frame[..32],
            [0; 32],
            "loop 1 frame {k} keeps lines 0-1 black"
        );
        assert_eq!(
            frame[32..48],
            held_line2[..],
            "loop 1 frame {k} holds line 2"
        );
    }
    assert_eq!(trace1[39][48..64], [0x0EEE; 16], "line 3 reaches white");

    // `$0716B8`: loop 2 holds only line 2; lines 0–1 brighten from black to white.
    let loop2 = op(PresentationOp::PaletteIncreaseTone {
        frames: 40,
        holds: Cow::Owned(vec![HOLD]),
    });
    let (_, trace2) = run_with_map(&mut cram, &loop2, 40, 40, &palettes, Some(&map));
    assert_eq!(trace2[0][0], 0x0222, "frame 40 steps black -> $0222");
    assert_eq!(trace2[39][..32], [0x0EEE; 32], "lines 0-1 reach white");
    assert_eq!(trace2[39][32..48], held_line2[..], "line 2 stays held");

    // `$0716EE`: copy `MapLines` (32 words) into `Saved[0..32]`.
    let map_copy = copy(PaletteSource::MapLines, PaletteBuffer::Saved, 0, 32);
    let _ = cram.apply(&map_copy, 90, &palettes, Some(&map), &mut 0);
    assert_eq!(cram.saved()[..32], map_pal[..32]);
    assert_eq!(cram.saved()[32..64], map_pal[32..64]);

    // `$071708`: 40-frame restore brings all 64 words to `map_pal`.
    let restore = op(PresentationOp::PaletteRestoreTone { frames: 40 });
    let (_, trace3) = run_with_map(&mut cram, &restore, 90, 40, &palettes, Some(&map));
    assert_eq!(trace3[39], map_pal);

    // `$07172C`: `Pal_VariableFadeToPal2` (mode 2) on already-matched lines 0–1
    // runs exactly 1 unchanged pass = 3 frames (`mode + 1`).
    let fade_up = op(PresentationOp::TwoLinePaletteFade {
        fade_in: true,
        mode: 2,
    });
    let (frames_matched, trace_matched) =
        run_with_map(&mut cram, &fade_up, 130, 3, &palettes, Some(&map));
    assert_eq!(frames_matched, Some(3));
    assert_eq!(trace_matched[2], map_pal);
    assert!(!cram.running());

    // Negative control / dynamic completion proof: when `Live[0..32]` is still
    // darker than `Saved[0..32]` (0x0000 -> 0x0246, largest nibble 6), the same
    // op blocks for `(6 + 1) * 3 = 21` frames rather than a fixed 3-frame wait.
    let mut darker = super::cram(dark_field, map_pal);
    let (frames_dark, trace_dark) =
        run_with_map(&mut darker, &fade_up, 0, 21, &palettes, Some(&map));
    assert_eq!(frames_dark, Some(21));
    assert_eq!(trace_dark[0][0], 0x0111, "pass 1 on frame 0");
    assert_eq!(trace_dark[14][0], 0x0245, "pass 5 still below target");
    assert_eq!(
        trace_dark[15][0], 0x0246,
        "pass 6 reaches target on frame 15"
    );
    assert_eq!(trace_dark[20][..32], map_pal[..32]);
    assert!(!darker.running());
}

/// `FieldObj_ReFaze` (`$0501C6`, `loc_50246` `$050246..$050285`): during the
/// 63 `Field_UpdateObjects` passes of `$07160C`, `$1C(a4)` counts down from
/// `$48` (72); passes 0..50 (`72..=23`) alternate words 54..60 between white
/// (`counter & 2 == 0`) and the six field words (`counter & 2 != 0`), and
/// passes 50..63 (`22..=10`) leave CRAM untouched.
#[test]
fn refaze_object_countdown_alternates_words_54_to_59_for_fifty_passes() {
    let none = ScenePalettes::default();
    let mut map_pal = [0x0246u16; 64];
    let field_words = [0x0246, 0x0468, 0x068A, 0x08AC, 0x0ACE, 0x0224];
    map_pal[54..60].copy_from_slice(&field_words);
    let map = map_with_palette(map_pal);
    let mut cram = cram(map_pal, map_pal);

    let spawn = SceneOp::ObjectAnimation {
        slot: 1,
        object_id: 0x02C0,
        art_tile: 0,
        frames: 63,
    };
    let _ = cram.apply(&spawn, 0, &none, Some(&map), &mut 0);
    // Applying the op arms the countdown without stepping before Field_UpdateObjects.
    assert_eq!(cram.view().words[54..60], field_words);

    for pass in 0u16..63 {
        cram.step_refaze_flash();
        let counter = 0x48 - pass;
        let expected = if counter > 0x16 && counter & 2 == 0 {
            [0x0EEE; 6]
        } else {
            field_words
        };
        assert_eq!(
            cram.view().words[54..60],
            expected,
            "pass {pass} (counter {counter:#x})"
        );
        assert_eq!(cram.view().words[..54], map_pal[..54]);
        assert_eq!(cram.view().words[60..64], map_pal[60..64]);
    }

    // After pass 49 the countdown is exhausted; a subsequent white fill is not
    // overwritten by later `Field_UpdateObjects` passes (e.g. `$071652`).
    cram.write_slice(54, &[0x0EEE; 6]);
    cram.step_refaze_flash();
    assert_eq!(cram.view().words[54..60], [0x0EEE; 6]);

    // Clearing scene state aborts an in-progress flash.
    let _ = cram.apply(&spawn, 0, &none, Some(&map), &mut 0);
    cram.clear_scene_flash();
    cram.write_slice(54, &[0x0222; 6]);
    cram.step_refaze_flash();
    assert_eq!(cram.view().words[54..60], [0x0222; 6]);
}
