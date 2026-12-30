//! #658 / #574: actual CRAM clocks and persistent outcomes, on isolated pack
//! fixtures, including Lashiec's fixed fades, both defeated guardians'
//! two-stage `Pal_IncreaseTone` + `loc_58666` loops, and `Event_ReFaze`'s
//! YES/NO branches and `Pal_VariableFadeToPal2` completion.
use super::*;
use psiv_core::{EventIndex, PaletteBuffer, PaletteSource, Scene, scene_for};

fn has(frame: &Frame, wanted: SceneOp) -> bool {
    frame.events.iter().any(|event| {
        matches!(event,
        RuntimeEvent::ScenePresentation { op, .. } if *op == wanted)
    })
}

fn at(frames: &[Frame], from: usize, wanted: SceneOp) -> usize {
    from + frames[from..]
        .iter()
        .position(|frame| has(frame, wanted.clone()))
        .expect("op emitted")
}

/// Fixed routines step the raw four-bit component (not the visible 3-bit
/// level) once a frame; black still takes one Out pass. In adds one display
/// frame and a final unchanged pass. This expectation does not call the model.
fn largest(words: &[u16]) -> usize {
    words
        .iter()
        .flat_map(|word| [word & 15, (word >> 4) & 15, (word >> 8) & 15])
        .max()
        .unwrap_or(0) as usize
}

#[test]
fn lashiec_fades_at_the_explosion_planet_and_map_boundaries() {
    if !pack_present() {
        return;
    }
    let mut runtime = runtime_on(
        0x174,
        [Some(CharId(0)), None, None, None, None],
        &[Flag::event(0x9B), Flag::event(0xA6)],
    );
    let before = runtime.game().snapshot();
    let (base, frames) = trace(&mut runtime, 0x8016);
    let events: Vec<_> = frames
        .iter()
        .flat_map(|frame| frame.events.clone())
        .collect();
    use SceneOp::{FadeIn as In, FadeOut as Out, InitVramAndCram as Init};
    super::super::fixed_fades::assert_fades(
        &events,
        &[Init, In, Out, Init, In, Out, Init, In, Out, In],
    );
    let raw_outs: Vec<_> = frames
        .iter()
        .enumerate()
        .filter_map(|(tick, frame)| has(frame, Out).then_some(tick))
        .collect();
    for &start in &raw_outs {
        let source = if start == 0 {
            base
        } else {
            frames[start - 1].words
        };
        let count = largest(&source).max(1);
        assert_eq!(
            frames[start + count - 1].words,
            [0; 64],
            "Out at {start} ends black"
        );
        if count > 1 {
            assert_ne!(
                frames[start + count - 2].words,
                [0; 64],
                "Out at {start} spent every pass"
            );
        }
    }
    let explosion = at(&frames, 0, SceneOp::PanelCreate(0x10A));
    let in_at = at(&frames, explosion, In);
    assert_eq!(in_at - explosion, 1, "panel DMA precedes explosion In");
    let source = frames[in_at - 1].words;
    let count = largest(&source) + 2;
    let resume = frames
        .iter()
        .position(|frame| frame.events.contains(&RuntimeEvent::SceneDialogueResume))
        .unwrap();
    assert_eq!(
        resume - in_at,
        count + 240,
        "fade frames plus the independent 240-frame hold"
    );
    let out = at(&frames, resume, Out);
    let third_init = at(&frames, out, Init);
    let planet = at(&frames, third_init, SceneOp::FlightPlanet);
    assert!(resume < out && out < third_init && third_init < planet);
    let planet_in = at(&frames, planet, In);
    let planet_out = at(&frames, planet_in, Out);
    let target = frames[planet_in - 1].words;
    assert_eq!(planet_out - planet_in, largest(&target) + 2 + 300);
    let load = frames
        .iter()
        .position(|frame| {
            frame
                .events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::MapChanged { .. }))
        })
        .unwrap();
    assert_eq!(
        load - planet_out,
        largest(&frames[planet_out - 1].words).max(1)
    );
    let final_in = at(&frames, load, In);
    assert!(planet_out < load && load < final_in);
    assert!(runtime.cram().display);
    assert_eq!(runtime.map_id().0, 0x162);
    assert_eq!(runtime.world_index(), 1);
    assert!(runtime.game().inventory().slots().contains(&0x8E));
    let after = runtime.game().snapshot();
    assert_eq!(before.event_flags, after.event_flags);
    assert_eq!(before.party, after.party);
    eprintln!(
        "Lashiec: {} frames; explosion In {in_at}, Run5 {resume}, Out {out}, Init {third_init}, planet {planet_in}..{planet_out}, map {load}, final In {final_in}",
        frames.len()
    );
}

fn guardian(
    event: u16,
    map: u16,
    defeated: u16,
    ops: Option<&'static [SceneOp]>,
) -> (Vec<Frame>, Runtime) {
    let mut runtime = runtime_on(map, [Some(CharId(0)), None, None, None, None], &[]);
    let mut expected = GameState::from_snapshot(&runtime.game().snapshot());
    expected.set(Flag::event(defeated)).unwrap();
    // The optional candidate is an explicit negative-control scene fixture.
    if let Some(ops) = ops {
        let original = scene_for(EventIndex(event)).unwrap();
        let candidate = Box::leak(Box::new(Scene { ops, ..*original }));
        assert!(runtime.install_runner(candidate, candidate.event));
    }
    let (_, frames) = if ops.is_none() {
        trace(&mut runtime, event)
    } else {
        trace_running(&mut runtime)
    };
    assert_eq!(runtime.map_id().0, map);
    assert_eq!(runtime.game().snapshot(), expected.snapshot());
    (frames, runtime)
}

fn at_matching(frames: &[Frame], from: usize, pick: impl Fn(&SceneOp) -> bool) -> usize {
    from + frames[from..]
        .iter()
        .position(|frame| {
            frame.events.iter().any(
                |event| matches!(event, RuntimeEvent::ScenePresentation { op, .. } if pick(op)),
            )
        })
        .expect("matching presentation op emitted")
}

#[test]
fn guardians_keep_the_field_palette_and_only_set_their_defeat_flags() {
    if !pack_present() {
        return;
    }
    for (event, map, flag) in [(0x64, 0xF6, 0xE5), (0x65, 0xFB, 0xE6)] {
        let (frames, runtime) = guardian(event, map, flag, None);
        let base = frames[0].words;
        let held_line2: Vec<u16> = runtime
            .data()
            .scene_palettes()
            .words(0x0029_6300)
            .expect("Pal_Init_Line_3 in pack")[..16]
            .to_vec();

        // Exact retail tone/main/restore clock: 40 + 40 + 10 + 40 = 130 loop
        // frames plus 3 dialogue/runner handoff ticks = 133 frames.
        assert_eq!(frames.len(), 133, "guardian {event:#x}");
        let loop1 = at_matching(&frames, 0, |op| {
            matches!(
                op,
                SceneOp::Presentation(PresentationOp::PaletteIncreaseTone { frames: 40, holds })
                    if holds.len() == 2
            )
        });
        let loop2 = at_matching(&frames, loop1 + 1, |op| {
            matches!(
                op,
                SceneOp::Presentation(PresentationOp::PaletteIncreaseTone { frames: 40, holds })
                    if holds.len() == 1
            )
        });
        let sfx = at(&frames, loop2 + 1, SceneOp::PlaySound(0xE6));
        let restore = at_matching(&frames, sfx, |op| {
            matches!(
                op,
                SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 40 })
            )
        });

        assert_eq!(loop2 - loop1, 40, "loop 1 spends 40 frames on {event:#x}");
        assert_eq!(
            sfx - loop2,
            50,
            "loop 2 (40) + DoMainUpdatesLoop (10) on {event:#x}"
        );
        assert_eq!(restore, sfx, "restore starts right after barrier SFX");
        assert_eq!(
            frames.len() - restore,
            41,
            "40 restore frames plus flag tick on {event:#x}"
        );

        // Distinguish brightening from fading: loop 1 holds lines 0-1 at the
        // map palette and line 2 at Pal_Init_Line_3 while line 3 brightens to
        // white; loop 2 brightens lines 0-1 to white too while holding line 2.
        for frame in &frames[loop1..loop2] {
            assert_eq!(frame.words[..32], base[..32]);
            assert_eq!(frame.words[32..48], held_line2[..]);
        }
        assert_eq!(
            frames[loop2 - 1].words[48..64],
            [0x0EEE; 16],
            "loop 1 brightens sprite line 3 to white"
        );
        for frame in &frames[loop2..loop2 + 40] {
            assert_eq!(frame.words[32..48], held_line2[..]);
        }
        assert_eq!(
            frames[loop2 + 39].words[..32],
            [0x0EEE; 32],
            "loop 2 brightens lines 0-1 to white"
        );
        assert_eq!(
            frames[sfx - 1].words[..32],
            [0x0EEE; 32],
            "10-frame DoMainUpdatesLoop holds the white flash"
        );
        assert_eq!(
            frames[restore + 39].words,
            base,
            "40-frame loc_58666 restores the exact field palette"
        );
        assert_eq!(runtime.cram().words, base);
        assert!(runtime.cram().display, "guardian events keep display lit");
        assert!(!frames.iter().any(|frame| frame.words == [0; 64]));
        assert!(!frames.iter().any(|frame| has(frame, SceneOp::FadeOut)));

        // Negative control: restoring a spurious `FadeOut` reaches black and
        // adds its palette fade frames.
        let scene = psiv_core::SCENES
            .iter()
            .find(|scene| scene.event.0 == event)
            .unwrap();
        let mut altered = scene.ops.to_vec();
        altered.insert(1, SceneOp::FadeOut);
        let (wrong, _) = guardian(
            event,
            map,
            flag,
            Some(Box::leak(altered.into_boxed_slice())),
        );
        assert!(wrong.iter().any(|frame| frame.words == [0; 64]));
        assert_eq!(
            wrong.len() - frames.len(),
            largest(&frames[0].words).max(1),
            "restored fade adds exactly its palette frames"
        );
    }
}

#[test]
fn refaze_yes_and_no_branches_match_retail_cram_clocks_and_outcomes() {
    if !pack_present() {
        return;
    }

    // YES arm (Megid): verify full CRAM progression, ordering, clock, and outcome.
    let mut yes_rt = runtime_on(
        0x0FE,
        [Some(CharId(0)), None, None, None, None],
        &[Flag::event(0xE4)],
    );
    let held_line2: Vec<u16> = yes_rt
        .data()
        .scene_palettes()
        .words(0x0029_6300)
        .expect("Pal_Init_Line_3 in pack")[..16]
        .to_vec();
    assert!(yes_rt.start_event(0x0063));
    let (base, frames, battle) = trace_running_with(&mut yes_rt, true, false);
    assert_eq!(battle, None);

    let fade_out = at_matching(&frames, 0, |op| {
        matches!(
            op,
            SceneOp::Presentation(PresentationOp::TwoLinePaletteFade {
                fade_in: false,
                mode: 5
            })
        )
    });
    let fade_out_len = largest(&base[..32]).max(1) * 6;
    assert_eq!(
        frames[fade_out + fade_out_len - 1].words[..32],
        [0; 32],
        "TwoLinePaletteFade out clears lines 0-1 to black"
    );
    assert_eq!(
        frames[fade_out + fade_out_len - 1].words[32..64],
        base[32..64],
        "TwoLinePaletteFade out leaves lines 2-3 lit"
    );

    let obj_2c0 = at_matching(&frames, fade_out, |op| {
        matches!(
            op,
            SceneOp::ObjectAnimation {
                object_id: 0x2C0,
                ..
            }
        )
    });
    let white_fill = at_matching(&frames, obj_2c0, |op| {
        matches!(
            op,
            SceneOp::Presentation(PresentationOp::PaletteCopy {
                source: PaletteSource::Fill(0x0EEE),
                destination: PaletteBuffer::Live,
                start: 54,
                words: 6,
            })
        )
    });
    assert_eq!(
        white_fill - obj_2c0,
        63,
        "$07160C DoMainUpdatesLoop blocks for 63 frames"
    );
    // `FieldObj_ReFaze` (`$0501C6`, `loc_50246`): during passes 0..50 of the
    // 63 `DoMainUpdatesLoop` updates, `$1C(a4)` counts from `$48` down to `$17`,
    // alternating words 54..60 between white (`counter & 2 == 0`) and field
    // colours (`counter & 2 != 0`); passes 50..63 keep the field colours.
    for pass in 0usize..63 {
        let frame = &frames[obj_2c0 + pass];
        let counter = 0x48u16 - pass as u16;
        let expected_54_60: [u16; 6] = if counter > 0x16 && counter & 2 == 0 {
            [0x0EEE; 6]
        } else {
            base[54..60].try_into().unwrap()
        };
        assert_eq!(
            frame.words[54..60],
            expected_54_60,
            "FieldObj_ReFaze flash pass {pass} (counter {counter:#x})"
        );
        assert_eq!(
            frame.words[..32],
            [0; 32],
            "pass {pass} keeps lines 0-1 black"
        );
        assert_eq!(frame.words[32..54], base[32..54]);
        assert_eq!(frame.words[60..64], base[60..64]);
    }
    assert_eq!(frames[white_fill].words[54..60], [0x0EEE; 6]);

    let restore64 = at_matching(&frames, white_fill, |op| {
        matches!(
            op,
            SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 64 })
        )
    });
    assert_eq!(restore64 - white_fill, 8, "$07162E DoMapUpdateLoop(7)");
    let fire_breath = at(&frames, restore64, SceneOp::PlaySound(0xC2));
    assert_eq!(
        fire_breath - restore64,
        64,
        "$071636 64-frame restore runs before FireBreath"
    );
    assert_eq!(
        frames[fire_breath - 1].words[54..60],
        base[54..60],
        "64-frame restore brings words 54..60 back from white"
    );

    let suspicion = at(&frames, fire_breath, SceneOp::PlaySound(0x9F));
    assert_eq!(
        suspicion - fire_breath,
        136,
        "$071652 DoMainUpdatesLoop($87) waits 136 frames after FireBreath"
    );
    let resume = frames[suspicion..]
        .iter()
        .position(|frame| frame.events.contains(&RuntimeEvent::SceneDialogueResume))
        .map(|off| suspicion + off)
        .expect("resume dialogue");
    assert_eq!(resume - suspicion, 1, "$071660 bare VInt_Prepare frame");

    // YES arm loops: 40 + 40 tone, 10 main updates, MapLines -> Saved + 0xE6 + 40 restore,
    // Tower music, Pal_VariableFadeToPal2 (3 frames when already restored).
    let loop1 = at_matching(&frames, resume, |op| {
        matches!(
            op,
            SceneOp::Presentation(PresentationOp::PaletteIncreaseTone { frames: 40, holds })
                if holds.len() == 2
        )
    });
    let loop2 = at_matching(&frames, loop1 + 1, |op| {
        matches!(
            op,
            SceneOp::Presentation(PresentationOp::PaletteIncreaseTone { frames: 40, holds })
                if holds.len() == 1
        )
    });
    let map_copy = at_matching(&frames, loop2 + 1, |op| {
        matches!(
            op,
            SceneOp::Presentation(PresentationOp::PaletteCopy {
                source: PaletteSource::MapLines,
                destination: PaletteBuffer::Saved,
                start: 0,
                words: 32,
            })
        )
    });
    let barrier = at(&frames, map_copy, SceneOp::PlaySound(0xE6));
    let restore40 = at_matching(&frames, barrier, |op| {
        matches!(
            op,
            SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 40 })
        )
    });
    let fade_up = at_matching(&frames, restore40, |op| {
        matches!(
            op,
            SceneOp::Presentation(PresentationOp::TwoLinePaletteFade {
                fade_in: true,
                mode: 2
            })
        )
    });

    assert_eq!(loop2 - loop1, 40);
    assert_eq!(map_copy - loop2, 50, "loop 2 (40) + DoMainUpdatesLoop (10)");
    assert_eq!(barrier, map_copy);
    assert_eq!(restore40, barrier);
    assert_eq!(fade_up - restore40, 40);
    assert_eq!(
        frames.len() - fade_up,
        4,
        "Pal_VariableFadeToPal2 spends 3 frames (1 unchanged pass) + return tick"
    );

    for frame in &frames[loop1..loop2] {
        assert_eq!(
            frame.words[..32],
            [0; 32],
            "Megid loop 1 holds lines 0-1 black"
        );
        assert_eq!(
            frame.words[32..48],
            held_line2[..],
            "Megid loop 1 holds line 2"
        );
    }
    assert_eq!(frames[loop2 - 1].words[48..64], [0x0EEE; 16]);
    for frame in &frames[loop2..loop2 + 40] {
        assert_eq!(
            frame.words[32..48],
            held_line2[..],
            "Megid loop 2 holds line 2"
        );
    }
    assert_eq!(frames[loop2 + 39].words[..32], [0x0EEE; 32]);
    assert_eq!(
        frames[fade_up - 1].words,
        base,
        "restore brings AngerTower_F2 back"
    );
    assert_eq!(yes_rt.cram().words, base);
    assert!(yes_rt.game().is_set(Flag::event(0xE1)));
    assert_eq!(
        yes_rt.game().roster().get(CharId(0)).unwrap().techniques[15],
        0x10
    );
    assert_eq!(yes_rt.saved_sound_index, 0x9A);

    // Negative control: when lines 0-1 are NOT yet restored (black instead of
    // `base[..32]`), `Pal_VariableFadeToPal2` (mode 2) blocks for
    // `(largest(&base[..32]) + 1) * 3` frames until lines 0-1 match `Saved`.
    let mut dark_rt = runtime_on(
        0x0FE,
        [Some(CharId(0)), None, None, None, None],
        &[Flag::event(0xE4)],
    );
    let original = scene_for(EventIndex(0x0063)).unwrap();
    let mut altered = original.ops.to_vec();
    // Replace `PaletteRestoreTone(40)` + `WaitFrames(40)` (ops 31..=32) with a
    // black fill on lines 0-1 so `TwoLinePaletteFade` must actually ramp up.
    altered[31] = SceneOp::Presentation(PresentationOp::PaletteCopy {
        source: PaletteSource::Fill(0),
        destination: PaletteBuffer::Live,
        start: 0,
        words: 32,
    });
    altered[32] = SceneOp::WaitFrames(1);
    let candidate = Box::leak(Box::new(Scene {
        ops: Box::leak(altered.into_boxed_slice()),
        ..*original
    }));
    assert!(dark_rt.install_runner(candidate, candidate.event));
    let (_, dark_frames, _) = trace_running_with(&mut dark_rt, true, false);
    let dark_fade_up = at_matching(&dark_frames, 0, |op| {
        matches!(
            op,
            SceneOp::Presentation(PresentationOp::TwoLinePaletteFade {
                fade_in: true,
                mode: 2
            })
        )
    });
    let expected_fade_frames = (largest(&base[..32]) + 1) * 3;
    assert!(
        expected_fade_frames > 3,
        "AngerTower_F2 lines 0-1 are non-black"
    );
    assert_eq!(
        dark_frames.len() - dark_fade_up,
        expected_fade_frames + 1,
        "Pal_VariableFadeToPal2 blocks until lines 0-1 reach Saved rather than a fixed wait"
    );
    assert_eq!(dark_rt.cram().words[..32], base[..32]);

    // Negative control for `FieldObj_ReFaze`: downgrading `WaitMainUpdates(63)`
    // (op 12) to `MapOnly` `Wait(63)` skips `Field_UpdateObjects`, so none of
    // the 50 `$050246` flashes fire during the 63-frame wait.
    let mut map_only_rt = runtime_on(
        0x0FE,
        [Some(CharId(0)), None, None, None, None],
        &[Flag::event(0xE4)],
    );
    let mut map_only_ops = original.ops.to_vec();
    map_only_ops[12] = SceneOp::Wait(63);
    let map_only_scene = Box::leak(Box::new(Scene {
        ops: Box::leak(map_only_ops.into_boxed_slice()),
        ..*original
    }));
    assert!(map_only_rt.install_runner(map_only_scene, map_only_scene.event));
    let (_, map_only_frames, _) = trace_running_with(&mut map_only_rt, true, false);
    let mo_obj = at_matching(&map_only_frames, 0, |op| {
        matches!(
            op,
            SceneOp::ObjectAnimation {
                object_id: 0x2C0,
                ..
            }
        )
    });
    assert!(
        map_only_frames[mo_obj..mo_obj + 63]
            .iter()
            .all(|frame| frame.words[54..60] == base[54..60]),
        "MapOnly Wait(63) runs no Field_UpdateObjects so FieldObj_ReFaze never flashes"
    );

    // NO arm: same pre-choice timing, sets $E1, starts battle $19, leaves Megid unset.
    let mut no_rt = runtime_on(
        0x0FE,
        [Some(CharId(0)), None, None, None, None],
        &[Flag::event(0xE4)],
    );
    no_rt
        .enable_battles(crate::test_pack::battle_files())
        .expect("battles enable");
    let before_tech15 = no_rt.game().roster().get(CharId(0)).unwrap().techniques[15];
    assert_ne!(before_tech15, 0x10);
    assert!(no_rt.start_event(0x0063));
    let (_, no_frames, no_battle) = trace_running_with(&mut no_rt, false, true);
    assert_eq!(no_battle, Some(0x19));
    assert!(no_rt.game().is_set(Flag::event(0xE1)));
    assert_eq!(
        no_rt.game().roster().get(CharId(0)).unwrap().techniques[15],
        before_tech15
    );
    let no_restore = at_matching(&no_frames, 0, |op| {
        matches!(
            op,
            SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 64 })
        )
    });
    let no_fire = at(&no_frames, no_restore, SceneOp::PlaySound(0xC2));
    assert_eq!(no_fire - no_restore, 64);
}
