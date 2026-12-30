//! The CRAM model against hand-worked cartridge arithmetic. Every expected
//! word below is worked from the instruction listing the op cites, on short
//! made-up palettes, never copied from the ROM or produced by the code under
//! test. The pack-backed scene runs are `crate::suites::palette`.

use std::collections::BTreeMap;

use psiv_core::{PaletteBuffer, PaletteHold, PaletteSource, PresentationOp, SceneOp};
use psiv_data::{PanelPalette, ScenePalettes};

use super::{Cram, CramView};

mod dezo_tone_loops;
mod display;
mod ending_loops;
mod flight;
mod le_roof_fades;

const LINE: usize = 16;

/// A CRAM with `live` and `saved` buffers, no program.
fn cram(live: [u16; 64], saved: [u16; 64]) -> Cram {
    Cram {
        view: CramView {
            words: live,
            ..CramView::default()
        },
        saved,
        program: None,
        queued: None,
        unshown: None,
        display_change: None,
        refaze_flash: None,
    }
}

fn filled(word: u16) -> [u16; 64] {
    [word; 64]
}

fn op(op: PresentationOp) -> SceneOp {
    SceneOp::Presentation(op)
}

/// Runs `op` the way a scene does: applied on frame `start`, then `frames - 1`
/// more ticks, the words recorded after each frame.
fn run(
    cram: &mut Cram,
    scene_op: SceneOp,
    start: u16,
    frames: u16,
    palettes: &ScenePalettes,
) -> Vec<[u16; 64]> {
    let mut trace = Vec::new();
    let _ = cram.apply(&scene_op, start, palettes, None, &mut 0);
    trace.push(cram.view().words);
    for k in 1..frames {
        cram.tick(start.wrapping_add(k), &mut 0);
        trace.push(cram.view().words);
    }
    trace
}

/// The frames of a trace on which any word changed.
fn changes(before: [u16; 64], trace: &[[u16; 64]]) -> Vec<usize> {
    let mut last = before;
    let mut out = Vec::new();
    for (k, words) in trace.iter().enumerate() {
        if *words != last {
            out.push(k);
        }
        last = *words;
    }
    out
}

fn tone(frames: u16, hold: Option<PaletteHold>) -> SceneOp {
    op(PresentationOp::PaletteIncreaseTone {
        frames,
        holds: match hold {
            Some(hold) => std::borrow::Cow::Owned(vec![hold]),
            None => std::borrow::Cow::Borrowed(&[]),
        },
    })
}

/// Acceptance: a 30-frame tone loop steps on every frame whose
/// `Main_Frame_Count & 3` is zero. Starting at count 0, 1, 2, 3 those are
/// k = 0,4..28 (8); 3,7..27 (7); 2,6..26 (7); 1,5..29 (8).
const PHASE_HITS: [&[usize]; 4] = [
    &[0, 4, 8, 12, 16, 20, 24, 28],
    &[3, 7, 11, 15, 19, 23, 27],
    &[2, 6, 10, 14, 18, 22, 26],
    &[1, 5, 9, 13, 17, 21, 25, 29],
];

/// The tone from black: each step is visible until white, seven steps, so
/// the first seven phase frames are exactly the frames the palette changes.
#[test]
fn a_thirty_frame_tone_steps_on_the_phase_frames() {
    let none = ScenePalettes::default();
    for start in 0u16..4 {
        let words = filled(0x0000);
        let mut cram = cram(words, words);
        let trace = run(&mut cram, tone(30, None), start, 30, &none);
        let hits = PHASE_HITS[usize::from(start)];
        assert_eq!(changes(words, &trace), hits[..7], "start {start}");
        assert_eq!(cram.view().words, filled(0x0EEE), "start {start}");
        assert!(!cram.running());
    }
}

/// Seven or eight steps, told apart on a word whose restore keeps moving for
/// more than eight: `$00EC` toward `$00EE` (`loc_58666` by hand: red C, A, 8,
/// 6, 4, 2, 0 over six steps to `$00E0`; step 7 borrows, `$00E0 - 2 = $00DE`,
/// green `$C0` differs from `$E0`, `- $20 = $00BE`; step 8: red E matches,
/// green `$A0` differs, `$009E`). A 30-frame loop from count 1 or 2 ends at
/// `$00BE`, from 0 or 3 at `$009E`.
#[test]
fn a_thirty_frame_loop_takes_seven_or_eight_steps_by_phase() {
    let none = ScenePalettes::default();
    let expected = [0x009E, 0x00BE, 0x00BE, 0x009E];
    for start in 0u16..4 {
        let mut cram = cram(filled(0x00EC), filled(0x00EE));
        let restore = op(PresentationOp::PaletteRestoreTone { frames: 30 });
        let trace = run(&mut cram, restore, start, 30, &none);
        let hits = PHASE_HITS[usize::from(start)];
        assert_eq!(changes(filled(0x00EC), &trace), hits, "start {start}");
        assert_eq!(
            cram.view().words[0],
            expected[usize::from(start)],
            "start {start}"
        );
    }
}

/// The step the tone applies is `Pal_IncreaseTone`'s: one level per
/// component, `$E` the ceiling, `$EEE` skipped, worked by hand.
#[test]
fn one_tone_step_matches_the_routine() {
    let none = ScenePalettes::default();
    let mut words = filled(0x0000);
    words[0] = 0x0642; // -> $864
    words[1] = 0x00EC; // red $C -> $E, green $E stays, blue 0 -> 2: $2EE
    words[2] = 0x0EEE; // skipped
    let mut cram = cram(words, words);
    let _ = cram.apply(&tone(1, None), 0, &none, None, &mut 0);
    assert_eq!(cram.view().words[..3], [0x0864, 0x02EE, 0x0EEE]);
    assert_eq!(cram.view().words[3], 0x0222);
    // Off phase: nothing.
    let mut cram = super::Cram {
        program: None,
        ..cram.clone()
    };
    let before = cram.view().words;
    let _ = cram.apply(&tone(1, None), 1, &none, None, &mut 0);
    assert_eq!(cram.view().words, before);
}

fn hold_palettes() -> ScenePalettes {
    let mut words = BTreeMap::new();
    words.insert(0x0029_6300, (0..16).map(|i| 0x0100 + i).collect());
    ScenePalettes::from_parts(words, BTreeMap::new())
}

const HOLD: PaletteHold = PaletteHold {
    source: PaletteSource::Rom(0x0029_6300),
    destination_ram: 0xFFFF_FB40,
    words: 16,
};

/// The hold is copied after the frame's tone step, every frame: line 2
/// equals the held words on every frame, the phase frames included (where a
/// copy before the step would leave them one level up).
#[test]
fn the_hold_is_written_after_the_step_every_frame() {
    let palettes = hold_palettes();
    let held: Vec<u16> = (0..16).map(|i| 0x0100 + i).collect();
    let words = filled(0x0222);
    let mut cram = cram(words, words);
    let trace = run(&mut cram, tone(8, Some(HOLD)), 0, 8, &palettes);
    for (k, frame) in trace.iter().enumerate() {
        assert_eq!(frame[2 * LINE..3 * LINE], held[..], "frame {k}");
    }
    // The other lines took the frame-0 and frame-4 steps: $222 -> $444 -> $666.
    assert_eq!(trace[0][0], 0x0444);
    assert_eq!(trace[7][0], 0x0666);
    assert_eq!(trace[7][63], 0x0666);
}

/// `loc_58666` steps every component toward `Palette_Table_Buffer_2`, the
/// saved buffer, with the whole-word borrow.
#[test]
fn the_restore_steps_toward_the_saved_buffer() {
    let none = ScenePalettes::default();
    let mut live = filled(0x0EEE);
    let mut saved = filled(0x0246);
    live[5] = 0x0000;
    saved[5] = 0x0002;
    let mut cram = cram(live, saved);
    let restore = op(PresentationOp::PaletteRestoreTone { frames: 40 });
    let trace = run(&mut cram, restore, 0, 40, &none);
    // One step: $EEE -> $CCC.
    assert_eq!(trace[0][0], 0x0CCC);
    // Red 6 is reached after 4 steps, green 4 after 5, blue 2 after 6;
    // ten phase frames in forty, so the restore finishes on frame 20.
    assert_eq!(trace[39][0], 0x0246);
    assert_eq!(trace[20][0], 0x0246);
    assert_eq!(trace[16][0], 0x0446);
    // The borrow: $0000 toward $0002 is $FDDE after one step (hand-worked in
    // `psiv_core::palette`'s tests), not a clamp at zero.
    assert_eq!(trace[0][5], 0xFDDE);
}

/// Recovery's flashes step only the first two lines and only red and green;
/// four up and four back return every word to the saved copy.
#[test]
fn the_recovery_flash_steps_red_and_green_of_two_lines() {
    let none = ScenePalettes::default();
    let mut live = filled(0x0246);
    live[40] = 0x0000;
    let mut cram = cram(live, live);
    let up = op(PresentationOp::PaletteToneFlash {
        brighten: true,
        words: 32,
        frames: 16,
    });
    let trace = run(&mut cram, up, 0, 16, &none);
    // Four phase frames: red 6 -> E (capped after 4), green 4 -> C, blue kept.
    assert_eq!(trace[15][0], 0x02CE);
    assert_eq!(trace[15][31], 0x02CE);
    assert_eq!(trace[15][32], 0x0246, "line 2 is not stepped");
    assert_eq!(trace[15][40], 0x0000);
    let down = op(PresentationOp::PaletteToneFlash {
        brighten: false,
        words: 32,
        frames: 16,
    });
    let trace = run(&mut cram, down, 16, 16, &none);
    assert_eq!(trace[15][..32], [0x0246; 32]);
}

fn copy(source: PaletteSource, destination: PaletteBuffer, start: u8, words: u8) -> SceneOp {
    op(PresentationOp::PaletteCopy {
        source,
        destination,
        start,
        words,
    })
}

/// The recovery's `trap #1` copies 32 words: lines 2 and 3 of the copy keep
/// what they held.
#[test]
fn the_recovery_copy_leaves_the_last_two_saved_lines() {
    let none = ScenePalettes::default();
    let live = filled(0x0246);
    let saved = filled(0x0EEE);
    let mut cram = cram(live, saved);
    let recovery = psiv_core::scene_for(psiv_core::EventIndex(0x0021)).expect("Event_Recovery");
    let _ = cram.apply(&recovery.ops[0], 0, &none, None, &mut 0);
    assert_eq!(cram.saved()[..32], [0x0246; 32]);
    assert_eq!(cram.saved()[32..], [0x0EEE; 32]);
}

#[test]
fn copies_fills_and_rom_loads_land_in_their_buffer() {
    let mut words = BTreeMap::new();
    words.insert(0x0002_EEA4, vec![0x0002, 0x0004, 0x0006]);
    let palettes = ScenePalettes::from_parts(words, BTreeMap::new());
    let mut cram = cram(filled(0x0246), filled(0x0000));
    // Saved -> live, all 64.
    let _ = cram.apply(
        &copy(
            PaletteSource::Buffer(PaletteBuffer::Saved),
            PaletteBuffer::Live,
            0,
            64,
        ),
        0,
        &palettes,
        None,
        &mut 0,
    );
    assert_eq!(cram.view().words, filled(0));
    // The ending's fifteen zeros at `$FFFFFB40` after a $EEE wash.
    let _ = cram.apply(
        &copy(PaletteSource::Fill(0x0EEE), PaletteBuffer::Live, 0, 64),
        0,
        &palettes,
        None,
        &mut 0,
    );
    let _ = cram.apply(
        &copy(PaletteSource::Fill(0), PaletteBuffer::Live, 32, 15),
        0,
        &palettes,
        None,
        &mut 0,
    );
    assert_eq!(cram.view().words[31], 0x0EEE);
    assert_eq!(cram.view().words[32..47], [0; 15]);
    assert_eq!(cram.view().words[47], 0x0EEE);
    // A ROM palette into the saved buffer.
    let _ = cram.apply(
        &copy(PaletteSource::Rom(0x0002_EEA4), PaletteBuffer::Saved, 0, 3),
        0,
        &palettes,
        None,
        &mut 0,
    );
    assert_eq!(cram.saved()[..4], [0x0002, 0x0004, 0x0006, 0x0000]);
    // A palette the pack lacks is listed, and nothing is written.
    let before = cram.view().words;
    let _ = cram.apply(
        &copy(PaletteSource::Rom(0x0012_3456), PaletteBuffer::Live, 0, 16),
        0,
        &palettes,
        None,
        &mut 0,
    );
    assert_eq!(cram.view().words, before);
    assert_eq!(cram.view().missing, vec![0x0012_3456]);
}

#[test]
fn single_word_writes() {
    let none = ScenePalettes::default();
    let mut cram = cram(filled(0x0000), filled(0x0000));
    let revision = cram.view().revision;
    let _ = cram.apply(
        &op(PresentationOp::SetPaletteWords {
            offset: 0x0C,
            first: 0x000E,
            second: 0x00E0,
        }),
        0,
        &none,
        None,
        &mut 0,
    );
    assert_eq!(cram.view().words[12..14], [0x000E, 0x00E0]);
    assert_ne!(cram.view().revision, revision);
    // `addi.w #$220` wraps as a word: $FF00 + $220 = $0120.
    cram.write(13, 0xFF00);
    let _ = cram.apply(
        &op(PresentationOp::AddPaletteWord {
            offset: 0x0D,
            add: 0x0220,
        }),
        0,
        &none,
        None,
        &mut 0,
    );
    assert_eq!(cram.view().words[13], 0x0120);
}

/// `loc_78296`: nine words at `destination_ram` per frame, the next after the
/// frame's corrected `dbf` wait.
#[test]
fn the_rykros_cycle_writes_a_frame_then_waits_its_delay() {
    let mut words = BTreeMap::new();
    words.insert(0x0007_82DA, (0..54u16).collect());
    let palettes = ScenePalettes::from_parts(words, BTreeMap::new());
    let mut cram = cram(filled(0xFFFF), filled(0));
    const DELAYS: &[u8] = &[2, 3];
    let cycle = op(PresentationOp::RykrosPaletteCycle {
        source_rom_addr: 0x0007_82DA,
        destination_ram: 0xFFFF_FB2E,
        words_per_frame: 9,
        delays: std::borrow::Cow::Borrowed(DELAYS),
    });
    let trace = run(&mut cram, cycle, 0, 5, &palettes);
    // `$FFFFFB2E` is word 23: frame 0 writes table words 0..9 at 23..32.
    let first: Vec<u16> = (0..9).collect();
    let second: Vec<u16> = (9..18).collect();
    assert_eq!(trace[0][23..32], first[..]);
    assert_eq!(trace[1][23..32], first[..]);
    assert_eq!(trace[2][23..32], second[..]);
    assert_eq!(trace[0][22], 0xFFFF);
    assert_eq!(trace[0][32], 0xFFFF);
}

/// `loc_6ED4E`: words 49..51 of `Palette_Line_4` from table words `n`,
/// `n + 7`, `n + 14`, every `frame_delay` frames.
#[test]
fn the_zio_ramp_writes_three_interleaved_words() {
    let mut words = BTreeMap::new();
    words.insert(0x0006_EE16, (100..121u16).collect());
    let palettes = ScenePalettes::from_parts(words, BTreeMap::new());
    let mut cram = cram(filled(0), filled(0));
    let ramp = op(PresentationOp::PaletteRampFromTable {
        source_rom_addr: 0x0006_EE16,
        destination_ram: 0xFFFF_FB60,
        steps: 7,
        frame_delay: 30,
    });
    let trace = run(&mut cram, ramp, 0, 210, &palettes);
    assert_eq!(trace[0][48..52], [0, 100, 107, 114]);
    assert_eq!(trace[29][49..52], [100, 107, 114]);
    assert_eq!(trace[30][49..52], [101, 108, 115]);
    assert_eq!(trace[180][49..52], [106, 113, 120]);
}

/// `loc_6E842`: a pass writes the first non-negative word and the word
/// `second_skip` bytes past the advanced pointer to the two words at
/// `offset`.
#[test]
fn the_engine_light_cycle_writes_pairs() {
    let mut words = BTreeMap::new();
    // Made-up table: 1, 2, $8000 (wraps to the start), 3, 4.
    words.insert(0x0006_E908, vec![1, 2, 0x8000, 3, 4]);
    let palettes = ScenePalettes::from_parts(words, BTreeMap::new());
    let mut cram = cram(filled(0), filled(0));
    let cycle = op(PresentationOp::PaletteCycleFromTable {
        source_rom_addr: 0x0006_E908,
        offset: 0x1C,
        second_skip: 2,
        steps: 3,
        frame_delay: 8,
    });
    let trace = run(&mut cram, cycle, 0, 24, &palettes);
    // Pass 1: d0 = word 0 = 1, the pointer now at word 1; the second word is
    // two bytes past it, word 2 = $8000.
    assert_eq!(trace[0][28..30], [1, 0x8000]);
    // Pass 2: d0 = word 1 = 2, second = word 3 = 3.
    assert_eq!(trace[8][28..30], [2, 3]);
    // Pass 3: word 2 is negative, the pointer goes back: d0 = 1, second $8000.
    assert_eq!(trace[16][28..30], [1, 0x8000]);
}

/// `Pal_VariableFadeOut`, `$ED52` = 1: the copy to the saved buffer, then a
/// pass every two frames until black; the op answers with the frames.
#[test]
fn a_variable_fade_out_answers_its_length() {
    let none = ScenePalettes::default();
    let mut live = filled(0);
    live[0] = 0x0246;
    let mut cram = cram(live, filled(0x0EEE));
    let fade = op(PresentationOp::VariablePaletteFade {
        fade_in: false,
        mode: 1,
    });
    // Largest nibble 6: six passes of two frames.
    assert_eq!(cram.apply(&fade, 0, &none, None, &mut 0), Some(12));
    assert_eq!(cram.saved()[0], 0x0246);
    assert_eq!(cram.view().words[0], 0x0135);
    for k in 1..12u16 {
        cram.tick(k, &mut 0);
    }
    assert_eq!(cram.view().words[0], 0x0000);
    assert!(!cram.running());
}

/// `Pal_VariableFadeIn`, `$ED52` = 1: copy, clear, one display-enable frame,
/// then passes up to the copy and one that changes nothing.
#[test]
fn a_variable_fade_in_answers_its_length() {
    let none = ScenePalettes::default();
    let mut live = filled(0);
    live[0] = 0x0246;
    let mut cram = cram(live, filled(0));
    let fade = op(PresentationOp::VariablePaletteFade {
        fade_in: true,
        mode: 1,
    });
    // 1 + (6 + 1) * 2.
    assert_eq!(cram.apply(&fade, 0, &none, None, &mut 0), Some(15));
    assert_eq!(cram.view().words[0], 0x0000);
    cram.tick(1, &mut 0);
    assert_eq!(cram.view().words[0], 0x0111);
    for k in 2..15u16 {
        cram.tick(k, &mut 0);
    }
    assert_eq!(cram.view().words[0], 0x0246);
}

/// A scene's map load held for `Pal_VariableFadeIn` (#612): `cram` as the
/// load left it, both buffers `lit`, with `shown` uploaded the frame before.
fn held(lit: [u16; 64], shown: [u16; 64]) -> Cram {
    let mut cram = cram(lit, lit);
    cram.hold_for_fade_in(shown);
    cram
}

/// `RefreshMap` returns with no VBlank and `Pal_VariableFadeIn` copies and
/// clears the buffer before its first: no frame shows the load's words until
/// the passes bring them up from black.
#[test]
fn a_map_load_held_for_a_fade_in_is_never_shown_lit() {
    let none = ScenePalettes::default();
    let mut lit = filled(0);
    lit[0] = 0x0246;
    let mut cram = held(lit, filled(0));
    let revision = cram.view().revision;
    assert_eq!(cram.view().words, filled(0), "the load's tick");
    // The tick after: the runtime steps the CRAM, then the scene emits the
    // fade-in.
    cram.tick(1, &mut 0);
    assert_eq!(cram.view().words, filled(0));
    let fade = op(PresentationOp::VariablePaletteFade {
        fade_in: true,
        mode: 1,
    });
    // The fade-in's length is worked from the load's words: 1 + (6 + 1) * 2.
    assert_eq!(cram.apply(&fade, 1, &none, None, &mut 0), Some(15));
    assert_eq!(*cram.saved(), lit, "the copy is the load's words");
    assert_eq!(cram.view().words, filled(0), "the display-enable frame");
    assert_eq!(cram.view().revision, revision, "no word changed yet");
    let mut levels = Vec::new();
    for k in 2..16u16 {
        cram.tick(k, &mut 0);
        levels.push(cram.view().words[0]);
    }
    assert_eq!(levels[0], 0x0111);
    assert!(levels.iter().all(|&word| word <= 0x0246));
    assert_eq!(cram.view().words, lit);
}

/// The words shown while the load is held are the ones the frame before it
/// uploaded, whatever they were: a load straight after a lit frame keeps it.
#[test]
fn a_held_load_keeps_the_last_uploaded_words() {
    let shown = filled(0x0222);
    let cram = held(filled(0x0EEE), shown);
    assert_eq!(cram.view().words, shown);
}

/// A map update program's write while the load is held lands in the buffer,
/// unshown, and the fade-in fades up to it.
#[test]
fn a_write_during_a_held_load_goes_to_the_buffer() {
    let none = ScenePalettes::default();
    let mut cram = held(filled(0x0222), filled(0));
    cram.write(5, 0x0444);
    assert_eq!(cram.view().words, filled(0));
    let fade = op(PresentationOp::VariablePaletteFade {
        fade_in: true,
        mode: 1,
    });
    let _ = cram.apply(&fade, 0, &none, None, &mut 0);
    assert_eq!(cram.saved()[5], 0x0444);
    assert_eq!(cram.saved()[4], 0x0222);
    assert_eq!(cram.view().words, filled(0));
}

/// Any record but the fade-in reads or writes the buffer as the load left
/// it, so the held words go live first.
#[test]
fn any_other_record_puts_a_held_load_live() {
    let none = ScenePalettes::default();
    let lit = filled(0x0222);
    // `PalFadeOut_ClrSpriteTbl` copies the load's words, then steps them.
    let mut cram = held(lit, filled(0));
    let _ = cram.apply(&SceneOp::FadeOut, 0, &none, None, &mut 0);
    assert_eq!(cram.view().words, filled(0x0111));
    assert_eq!(*cram.saved(), lit);
    // A one-word write lands on the load's words, not the shown ones.
    let mut cram = held(lit, filled(0));
    let _ = cram.apply(
        &op(PresentationOp::SetPaletteWords {
            offset: 0,
            first: 0x0EEE,
            second: 0x0EEE,
        }),
        0,
        &none,
        None,
        &mut 0,
    );
    assert_eq!(cram.view().words[..2], [0x0EEE; 2]);
    assert_eq!(cram.view().words[2..], lit[2..]);
    // The variable fade-out fades the load's words, not the shown ones.
    let mut cram = held(lit, filled(0));
    let fade = op(PresentationOp::VariablePaletteFade {
        fade_in: false,
        mode: 1,
    });
    assert_eq!(cram.apply(&fade, 0, &none, None, &mut 0), Some(4));
    assert_eq!(*cram.saved(), lit);
    assert_eq!(cram.view().words, filled(0x0111));
}

/// `Pal_VariableFadeToRed`/`FromRed`: eight stages of `delay + 1` frames.
#[test]
fn the_red_fades_take_green_and_blue_down_and_back() {
    let none = ScenePalettes::default();
    let mut cram = cram(filled(0x0EEE), filled(0));
    let trace = run(
        &mut cram,
        op(PresentationOp::FadeToRed { lines: 1 }),
        0,
        16,
        &none,
    );
    assert_eq!(trace[0][0], 0x0CCE);
    assert_eq!(trace[15][0], 0x000E);
    assert_eq!(cram.saved()[0], 0x0EEE);
    let trace = run(
        &mut cram,
        op(PresentationOp::FadeFromRed { lines: 1 }),
        16,
        16,
        &none,
    );
    assert_eq!(trace[0][0], 0x022E);
    assert_eq!(trace[15][0], 0x0EEE);
}

/// `InitVRAMAndCRAM`, `LoadPalette` and `Panel_Create` read the pack.
#[test]
fn scene_loads_read_the_pack() {
    let mut words = BTreeMap::new();
    words.insert(0x0009_F2BC, vec![0x0002; 64]);
    words.insert(0x001D_E0B8, vec![0x0004; 16]);
    words.insert(0x0009_F37C, vec![0x0006; 16]);
    words.insert(0x0009_F39C, vec![0x0008; 16]);
    let mut panels = BTreeMap::new();
    panels.insert(
        0x18B,
        vec![
            PanelPalette {
                art_tile: 0x8100,
                rom_addr: 0x0009_F37C,
            },
            PanelPalette {
                art_tile: 0xE100,
                rom_addr: 0x0009_F39C,
            },
        ],
    );
    let palettes = ScenePalettes::from_parts(words, panels);
    // `InitVRAMAndCRAMAfterFadeOut`: `DMAPlanes_VInt`'s frame, then
    // `Pal_Init`; the copy is its fade-out's.
    let mut cram = cram(filled(0), filled(0x0246));
    assert_eq!(
        cram.apply(&SceneOp::InitVramAndCram, 0, &palettes, None, &mut 0),
        None
    );
    assert_eq!(cram.view().words, filled(0), "not before the frame");
    cram.tick(1, &mut 0);
    assert_eq!(cram.view().words, filled(0x0002));
    assert_eq!(cram.saved(), &filled(0x0246));
    assert!(!cram.running());
    let _ = cram.apply(
        &SceneOp::LoadPalette {
            rom_addr: 0x001D_E0B8,
            words: 16,
            start: 48,
        },
        0,
        &palettes,
        None,
        &mut 0,
    );
    assert_eq!(cram.view().words[48..], [0x0004; 16]);
    let _ = cram.apply(&SceneOp::PanelCreate(0x18B), 0, &palettes, None, &mut 0);
    // $8100: line 0; $E100: `$E1 & $70` = $60 bytes, line 3.
    assert_eq!(cram.view().words[..16], [0x0006; 16]);
    assert_eq!(cram.view().words[16..32], [0x0002; 16]);
    assert_eq!(cram.view().words[48..], [0x0008; 16]);
}

/// `PalFadeOut_ClrSpriteTbl` (`$04223E`) on a made-up palette: the copy,
/// then every nibble down one a pass, one frame a pass, until the pass that
/// leaves every word zero: fourteen for `$0E52`, whose largest nibble is
/// `$E`, worked word by word below.
#[test]
fn the_fixed_fade_out_steps_one_level_a_frame() {
    let none = ScenePalettes::default();
    let mut words = filled(0);
    words[0] = 0x0E52;
    words[1] = 0x0003;
    let mut fade = cram(words, filled(0));
    assert_eq!(
        fade.apply(&SceneOp::FadeOut, 0, &none, None, &mut 0),
        Some(14)
    );
    assert_eq!(*fade.saved(), words, "the copy comes first");
    // Pass 1, this frame: $0E52 -> $0D41, $0003 -> $0002.
    assert_eq!(fade.view().words[..2], [0x0D41, 0x0002]);
    fade.tick(1, &mut 0);
    // Pass 2: $0C30, $0001.
    assert_eq!(fade.view().words[..2], [0x0C30, 0x0001]);
    fade.tick(2, &mut 0);
    // Pass 3: red stays at zero, the others go on: $0B20, $0000.
    assert_eq!(fade.view().words[..2], [0x0B20, 0x0000]);
    for frame in 3..13 {
        fade.tick(frame, &mut 0);
    }
    // Pass 13: only blue is left, at one.
    assert_eq!(fade.view().words[..2], [0x0100, 0x0000]);
    fade.tick(13, &mut 0);
    assert_eq!(fade.view().words, filled(0), "pass 14, black");
    assert!(!fade.running());
    // An already black palette still spends its one pass.
    let mut black = cram(filled(0), filled(0x0246));
    assert_eq!(
        black.apply(&SceneOp::FadeOut, 0, &none, None, &mut 0),
        Some(1)
    );
    assert_eq!(*black.saved(), filled(0));
}

/// `Pal_FadeIn` (`$0421D4`) on a made-up palette: the copy and the clear on
/// the record's frame, which is `VDP_EnableDisplay`'s, then one pass a frame
/// toward the copy, the last changing nothing.
#[test]
fn the_fixed_fade_in_steps_up_after_the_display_frame() {
    let none = ScenePalettes::default();
    let mut words = filled(0);
    words[0] = 0x0024;
    let mut cram = cram(words, filled(0));
    // Four passes change $0024 ($0011, $0022, $0023, $0024), a fifth does not.
    assert_eq!(
        cram.apply(&SceneOp::FadeIn, 0, &none, None, &mut 0),
        Some(1 + 5)
    );
    assert_eq!(*cram.saved(), words);
    assert_eq!(cram.view().words, filled(0), "cleared on the display frame");
    let mut shown = Vec::new();
    for frame in 1..6 {
        cram.tick(frame, &mut 0);
        shown.push(cram.view().words[0]);
    }
    assert_eq!(shown, [0x0011, 0x0022, 0x0023, 0x0024, 0x0024]);
    assert!(!cram.running());
}

/// Negative control for the two tests above: the variable fades at mode 1
/// (two frames a pass), which share their arithmetic, answer other lengths
/// and leave other words on the same frame.
#[test]
fn a_two_frame_fade_is_not_the_fixed_one() {
    let none = ScenePalettes::default();
    let mut words = filled(0);
    words[0] = 0x0E52;
    let mut fixed = cram(words, filled(0));
    let mut variable = cram(words, filled(0));
    let slow = op(PresentationOp::VariablePaletteFade {
        fade_in: false,
        mode: 1,
    });
    assert_ne!(
        fixed.apply(&SceneOp::FadeOut, 0, &none, None, &mut 0),
        variable.apply(&slow, 0, &none, None, &mut 0)
    );
    fixed.tick(1, &mut 0);
    variable.tick(1, &mut 0);
    assert_ne!(fixed.view().words[0], variable.view().words[0]);
}

#[test]
fn the_elsydeon_break_tones_to_white_and_back_in_forty_frames() {
    // `TextAction_ElsydeonBroken`: the buffer to the copy, twenty frames of
    // `Pal_IncreaseTone`, twenty of `loc_58666`. From frame 0 the steps land
    // on frames 0, 4, 8, 12, 16 (up) and 20, 24, 28, 32, 36 (back): a level-1
    // word (`$222`) rises five levels to `$CCC` and returns.
    let mut cram = cram(filled(0x0222), filled(0));
    cram.tone_and_back(20, 0, &mut 0);
    assert_eq!(
        cram.saved(),
        &filled(0x0222),
        "the whole buffer is copied first"
    );
    assert_eq!(cram.view().words, filled(0x0444), "frame 0 steps at once");
    for frame in 1..20 {
        cram.tick(frame, &mut 0);
    }
    assert_eq!(cram.view().words, filled(0x0CCC), "the top, after frame 19");
    cram.tick(20, &mut 0);
    assert_eq!(cram.view().words, filled(0x0AAA), "frame 20 starts back");
    for frame in 21..40 {
        cram.tick(frame, &mut 0);
    }
    assert_eq!(cram.view().words, filled(0x0222), "back on the copy");
    assert!(!cram.running(), "both loops are done");
    cram.tick(40, &mut 0);
    assert_eq!(cram.view().words, filled(0x0222));
}

/// The literal boarding copy crosses the live/saved boundary. The source
/// words are made up so this check needs no pack and catches clipping at 64.
#[test]
fn boarding_palette_copy_writes_line_three_and_the_adjacent_saved_word() {
    let live = std::array::from_fn(|n| n as u16);
    let saved = filled(0x0EEE);
    let values: Vec<u16> = (100..117).collect();
    let palettes = ScenePalettes::from_parts(
        BTreeMap::from([(0x0029_754E, values.clone())]),
        BTreeMap::new(),
    );
    let mut cram = cram(live, saved);
    let copy = op(PresentationOp::PaletteCopy {
        source: PaletteSource::Rom(0x0029_754E),
        destination: PaletteBuffer::Live,
        start: 48,
        words: 17,
    });
    let _ = cram.apply(&copy, 0, &palettes, None, &mut 0);
    let mut expected = live;
    expected[48..].copy_from_slice(&values[..16]);
    assert_eq!(cram.view().words, expected);
    let mut expected_saved = saved;
    expected_saved[0] = values[16];
    assert_eq!(cram.saved(), &expected_saved);
    assert!(cram.view().missing.is_empty());
    let revision = cram.view().revision;
    let _ = cram.apply(&copy, 1, &palettes, None, &mut 0);
    assert_eq!(
        cram.view().revision,
        revision,
        "identical copy changes no live word"
    );
}

/// The Aiedo inn's resume (`ps4.asm:136436-136453`) after its scene: the
/// palette it kept goes back with the screen still black for the 60 frames
/// of `DMAPlane_A_VInt`, then `Pal_FadeIn`'s display frame, then one pass a
/// frame up to the kept words: `$0024` by `$0011`, `$0022`, `$0023`, `$0024`.
#[test]
fn the_inn_resume_holds_black_then_fades_its_palette_in() {
    let mut kept = filled(0);
    kept[0] = 0x0024;
    kept[63] = 0x0002;
    let mut cram = cram(filled(0), filled(0x0EEE));
    cram.inn_resume_fade_in(kept, 0, &mut 0);
    assert_eq!(*cram.saved(), kept, "the kept words are the fade's copy");
    let mut shown = vec![cram.view().words];
    for frame in 1..70 {
        cram.tick(frame, &mut 0);
        shown.push(cram.view().words);
    }
    for (frame, words) in shown.iter().enumerate().take(61) {
        assert_eq!(*words, filled(0), "frame {frame} is still black");
    }
    let firsts: Vec<_> = shown[61..66]
        .iter()
        .map(|words| (words[0], words[63]))
        .collect();
    assert_eq!(
        firsts,
        [
            (0x0011, 0x0001),
            (0x0022, 0x0002),
            (0x0023, 0x0002),
            (0x0024, 0x0002),
            (0x0024, 0x0002)
        ]
    );
    assert_eq!(shown[69], kept);
    assert!(!cram.running());
}

/// Negative control: a resume over a lit palette clears it first, so the
/// kept words never show before the fade (a resume that only copied them
/// back would show them on its first frame).
#[test]
fn the_inn_resume_does_not_show_its_palette_at_once() {
    let mut kept = filled(0x0024);
    kept[1] = 0x0EEE;
    let mut cram = cram(kept, filled(0));
    cram.inn_resume_fade_in(kept, 0, &mut 0);
    assert_eq!(cram.view().words, filled(0));
}

/// `move.w #$666, $FB5E.w` (`$073C9E`) and the flight's caption word are one
/// word of the buffer, so `PalFadeOut_ClrSpriteTbl` steps the text down with
/// everything else: `$0EEE` a level a frame, black on the fourteenth.
#[test]
fn the_text_colour_is_a_buffer_word_the_fades_step() {
    let none = ScenePalettes::default();
    let mut cram = cram(filled(0), filled(0));
    let _ = cram.apply(
        &SceneOp::SetTextColour { colour: 0x0EEE },
        0,
        &none,
        None,
        &mut 0,
    );
    let slot = super::TEXT_COLOUR_SLOT;
    assert_eq!(slot, 47);
    let mut expected = filled(0);
    expected[slot] = 0x0EEE;
    assert_eq!(cram.view().words, expected, "only the text word is written");
    let trace = run(&mut cram, SceneOp::FadeOut, 1, 14, &none);
    assert_eq!(trace[0][slot], 0x0DDD);
    assert_eq!(trace[1][slot], 0x0CCC);
    assert_eq!(trace[13][slot], 0);
}

#[test]
fn repeated_unresolved_palettes_are_deduplicated_in_missing() {
    let empty = ScenePalettes::default();
    let mut cram = cram(filled(0), filled(0));
    let copy_a = SceneOp::Presentation(PresentationOp::PaletteCopy {
        source: PaletteSource::Rom(0x0012_3456),
        destination: PaletteBuffer::Live,
        start: 0,
        words: 16,
    });
    let copy_b = SceneOp::Presentation(PresentationOp::PaletteCopy {
        source: PaletteSource::Rom(0x0065_4321),
        destination: PaletteBuffer::Live,
        start: 0,
        words: 16,
    });
    let cycle_a = SceneOp::Presentation(PresentationOp::PaletteCycleFromTable {
        source_rom_addr: 0x0012_3456,
        offset: 0,
        second_skip: 1,
        steps: 2,
        frame_delay: 1,
    });
    for frame in 0..10 {
        let _ = cram.apply(&copy_a, frame, &empty, None, &mut 0);
        let _ = cram.apply(&copy_b, frame, &empty, None, &mut 0);
        let _ = cram.apply(&cycle_a, frame, &empty, None, &mut 0);
    }
    assert_eq!(cram.view().missing, vec![0x0012_3456, 0x0065_4321]);
}
