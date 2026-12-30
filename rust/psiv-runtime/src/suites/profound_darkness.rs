//! `Cutscene_ProfoundDarkness` (`$8020`, `loc_78ECE` `$078ECE..$078F3D`) on the
//! pack: verifies every one of the 600 passes against an independent US
//! `revision > 0` reference (#575).

use psiv_core::battle::{HV_SURROGATE, Lcg41};
use psiv_core::{CameraPlane, CharId, Flag, Input, PresentationOp, SceneOp};
use psiv_data::{MapId, UpdateProgram};

use super::palette::{pack_present, runtime_at};
use crate::{RuntimeEvent, ScrollWrite};

const PARTY: [Option<CharId>; 5] = [
    Some(CharId(0)),
    Some(CharId(3)),
    Some(CharId(5)),
    Some(CharId(8)),
    Some(CharId(9)),
];

/// Runs all 600 passes of `Cutscene_ProfoundDarkness` on map `0x108`
/// (`TheEdge_Part9`) and checks CRAM words, `MapUpdate_TheEdgePart2_PalLine2`,
/// `loc_55D78` VSRAM writes and `Camera_Y_Pos_FG`, `SFXID_Tandle` timing,
/// `UpdateRNGSeed2` seed rotation, `RunMapUpdates` silence, and post-loop
/// reset/battle handoff on every tick against an independent US reference.
#[test]
fn profound_darkness_flash_loop_matches_us_600_pass_reference() {
    if !pack_present() {
        return;
    }
    let mut runtime = runtime_at(0x108, (0x100, 0x160), PARTY, &[]);

    // Independently fetch the two cartridge tables from the pack.
    let edge_frames = runtime
        .data()
        .map(MapId(0x108))
        .expect("map 0x108")
        .map_updates
        .as_deref()
        .expect("map 0x108 map_updates")
        .iter()
        .find_map(|entry| match &entry.program {
            UpdateProgram::EdgeLine {
                sliding: true,
                frames,
            } => Some(frames.clone()),
            _ => None,
        })
        .expect("MapUpdate_TheEdgePart2_PalLine2 on map 0x108");
    assert_eq!(edge_frames.len(), 14);

    let scroll_samples = runtime
        .data()
        .maps()
        .find_map(|(_, record)| {
            record.map_updates.as_deref()?.iter().find_map(|entry| {
                if let UpdateProgram::Scroll { samples, .. } = &entry.program
                    && samples.len() == 256
                {
                    Some(samples.clone())
                } else {
                    None
                }
            })
        })
        .expect("loc_423B4 wave table in pack");
    assert_eq!(scroll_samples.len(), 256);

    assert!(runtime.start_event(0x8020));
    let loop_op = SceneOp::Presentation(PresentationOp::ProfoundDarknessFlashLoop {
        passes: 600,
        initial_countdown: 16,
    });

    // Step up to the tick right before the loop starts so we can snapshot the
    // exact pre-loop CRAM, counters, calls, and RNG state.
    let mut pre_words = runtime.cram().words;
    let mut pre_counters = runtime.map_updates().counters;
    let mut pre_calls = runtime.map_updates().calls;
    let mut pre_seed = runtime.rng.seed();
    let mut pre_frame = runtime.frames;
    let mut first_events = None;
    for _ in 0..500 {
        pre_words = runtime.cram().words;
        pre_counters = runtime.map_updates().counters;
        pre_calls = runtime.map_updates().calls;
        pre_seed = runtime.rng.seed();
        pre_frame = runtime.frames;
        let events = runtime.tick(Input::Neutral);
        if events.iter().any(
            |event| matches!(event, RuntimeEvent::ScenePresentation { op, .. } if *op == loop_op),
        ) {
            first_events = Some(events);
            break;
        }
    }
    let first_events = first_events.expect("ProfoundDarknessFlashLoop emitted");

    // Independent hand-worked reference mirroring `ps4.asm:157979-158022`
    // (US `revision > 0`), `MapUpdate_TheEdgePart2_PalLine2`, and `loc_55D78`.
    let mut ref_words = pre_words;
    let untouched_line1: [u16; 15] = pre_words[1..16].try_into().unwrap();
    let untouched_lines23: [u16; 32] = pre_words[32..64].try_into().unwrap();
    let mut ref_c1 = pre_counters[1];
    let mut ref_c2 = pre_counters[2];
    let mut ref_rng = Lcg41::new(pre_seed);
    let mut ref_frame = pre_frame;
    let mut ref_d6: u16 = 16;

    let mut flash_passes = 0usize;
    let mut quiet_passes = 0usize;
    let mut tandle_passes = Vec::new();
    let mut rng_reload_passes = Vec::new();
    let mut saw_negative_fg_y = false;

    for pass in 0..600usize {
        let events = if pass == 0 {
            first_events.clone()
        } else {
            runtime.tick(Input::Neutral)
        };

        // Top-of-tick VInt: `Main_Frame_Count += 1`, `UpdateRNGSeed`.
        ref_frame = ref_frame.wrapping_add(1);
        ref_rng.step();
        assert_eq!(runtime.frames, ref_frame, "pass {pass}: frame count");

        // 1. `MapUpdate_TheEdgePart2_PalLine2` (`$055CDA`).
        if ref_frame & 3 == 0 {
            if usize::from(ref_c1) >= edge_frames.len() {
                ref_c1 = 0;
            }
            for write in &edge_frames[usize::from(ref_c1)] {
                ref_words[usize::from(write.slot)] = write.word;
            }
            ref_c1 = ref_c1.wrapping_add(1);
            if usize::from(ref_c1) >= edge_frames.len() {
                ref_c1 = 0;
            }
        }

        // 2. `loc_55D78` (`$055D78`): 20 (fg, bg) VSRAM pairs and `Camera_Y_Pos_FG`.
        ref_c2 = ref_c2.wrapping_add(1);
        let (_, bg_y) = runtime.camera().position_on(CameraPlane::Background);
        let mut expected_scroll = Vec::with_capacity(40);
        for row in 0..20u16 {
            let sample = scroll_samples[usize::from(ref_c2.wrapping_add((row * 0x2C) as u8))];
            let disp = i16::from(sample as i8) >> 5;
            expected_scroll.push(ScrollWrite {
                offset: row * 4,
                word: disp as u16,
            });
            expected_scroll.push(ScrollWrite {
                offset: row * 4 + 2,
                word: bg_y as u16,
            });
        }
        let expected_fg_y = i32::from(expected_scroll[0].word as i16);
        if expected_fg_y < 0 {
            saw_negative_fg_y = true;
        }

        // 3. US `revision > 0` countdown, `$0222` flash, Tandle, `UpdateRNGSeed2`.
        ref_d6 = ref_d6.wrapping_sub(1);
        let mut expect_tandle = false;
        if ref_d6 < 8 {
            flash_passes += 1;
            ref_words[0] = ref_words[0].wrapping_add(0x0222);
            for pair in ref_words[16..32].as_chunks_mut::<2>().0 {
                let long = ((u32::from(pair[0]) << 16) | u32::from(pair[1]))
                    .wrapping_add(0x0222_0222)
                    & 0x0EEE_0EEE;
                pair[0] = (long >> 16) as u16;
                pair[1] = long as u16;
            }
            if ref_d6 == 7 {
                expect_tandle = true;
                tandle_passes.push(pass);
            }
            if ref_d6 == 0 {
                // `UpdateRNGSeed2`: `(hv + frame).wrapping_sub(seed_word)`, `ror seed_word`.
                let roll = HV_SURROGATE
                    .wrapping_add(ref_frame)
                    .wrapping_sub(ref_rng.seed_word());
                ref_rng.rotate_seed_word();
                ref_d6 = (roll & 0x007F).wrapping_add(9);
                rng_reload_passes.push(pass);
            }
        } else {
            quiet_passes += 1;
        }

        // Assert every observable surface on this pass.
        assert_eq!(runtime.cram().words, ref_words, "pass {pass}: CRAM words");
        assert_eq!(
            runtime.cram().words[1..16],
            untouched_line1,
            "pass {pass}: line 1 words 1..16 untouched"
        );
        assert_eq!(
            runtime.cram().words[32..64],
            untouched_lines23,
            "pass {pass}: lines 2-3 untouched"
        );
        assert_eq!(
            runtime.rng.seed(),
            ref_rng.seed(),
            "pass {pass}: RNG seed matches UpdateRNGSeed2 cadence"
        );
        assert_eq!(
            runtime.map_updates().calls,
            pre_calls,
            "pass {pass}: RunMapUpdates must never run"
        );
        assert_eq!(
            runtime.map_updates().counters[1],
            ref_c1,
            "pass {pass}: $ECF3"
        );
        assert_eq!(
            runtime.map_updates().counters[2],
            ref_c2,
            "pass {pass}: $ECFF"
        );
        assert!(
            runtime.map_updates().vertical_scroll,
            "pass {pass}: vertical scroll active"
        );
        assert_eq!(
            runtime.map_updates().scroll_writes,
            expected_scroll,
            "pass {pass}: VSRAM scroll writes"
        );
        assert_eq!(
            runtime.camera().position_on(CameraPlane::Foreground).1,
            expected_fg_y,
            "pass {pass}: Camera_Y_Pos_FG preserves signed loc_55D78 word"
        );
        assert_eq!(
            runtime.sprite_camera().position(),
            (0, 0),
            "pass {pass}: sprite camera stays frozen at pre-loop (0, 0)"
        );
        let tandle_count = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    RuntimeEvent::ScenePresentation {
                        op: SceneOp::PlaySound(0xCE),
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            tandle_count,
            usize::from(expect_tandle),
            "pass {pass}: SFXID_Tandle count"
        );
    }

    assert!(
        flash_passes >= 8,
        "at least one full 8-frame flash burst ran"
    );
    assert!(quiet_passes > 0, "non-flash passes occurred");
    assert!(
        tandle_passes.len() >= 2,
        "multiple SFXID_Tandle flashes triggered across 600 passes"
    );
    assert_eq!(tandle_passes[0], 8, "initial d6=16 hits d6==7 on pass 8");
    assert_eq!(
        rng_reload_passes[0], 15,
        "initial burst reloads d6 on pass 15"
    );
    assert!(
        saw_negative_fg_y,
        "negative loc_55D78 Camera_Y_Pos_FG values were preserved"
    );

    // Release tick (tick T + 600): vertical scroll cleared, camera zeroed,
    // MUSIC_BLACK_BLOOD played, WaitFrames(1) blocks one frame.
    let release_events = runtime.tick(Input::Neutral);
    assert!(!runtime.map_updates().vertical_scroll);
    assert!(runtime.map_updates().scroll_writes.is_empty());
    assert_eq!(
        runtime.camera().position_on(CameraPlane::Foreground),
        (0, 0)
    );
    assert_eq!(
        runtime.camera().position_on(CameraPlane::Background),
        (0, 0)
    );
    assert_eq!(runtime.map_updates().calls, pre_calls);
    assert!(release_events.iter().any(|event| matches!(
        event,
        RuntimeEvent::ScenePresentation {
            op: SceneOp::SetCameraPos { x: 0, y: 0 },
            ..
        }
    )));
    assert!(release_events.iter().any(|event| matches!(
        event,
        RuntimeEvent::ScenePresentation {
            op: SceneOp::PlaySound(0xA8),
            ..
        }
    )));

    // Tick T + 601: retained dialogue entry 3 opens.
    let dialogue_events = runtime.tick(Input::Neutral);
    assert!(
        dialogue_events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::SceneDialogue { entry: 3 })),
        "retained dialogue 3 opens after the 1-frame VInt_Prepare: {dialogue_events:?}"
    );
    runtime.dialogue_closed();

    // Closing dialogue sets EventFlag_ProfoundDarkness ($E8), saves $FE, sets
    // Map_Load_Flags bits 3 and 7 ($88), and enters final battle $1A.
    let handoff = runtime.tick(Input::Neutral);
    assert!(runtime.game().is_set(Flag::event(0xE8)));
    assert_eq!(runtime.saved_sound_index(), 0xFE);
    assert_eq!(runtime.map_load_flags & 0x88, 0x88);
    assert!(
        handoff
            .iter()
            .any(|event| matches!(event, RuntimeEvent::EventBattleEntered { index: 0x1A, .. })),
        "final battle 0x1A entered: {handoff:?}"
    );
}
