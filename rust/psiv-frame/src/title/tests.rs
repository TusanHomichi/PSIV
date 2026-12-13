use super::*;

#[test]
fn recolor_press_start_rgba_replaces_only_nontransparent_prompt_pixels() {
    let base = vec![
        238, 238, 65, 255, // opaque prompt pixel -> recoloured
        238, 238, 65, 128, // semi-transparent prompt pixel -> alpha kept
        238, 238, 65, 0, // transparent prompt pixel -> untouched
        10, 20, 30, 255, // non-prompt pixel -> untouched
    ];
    let mut out = vec![0u8; base.len()];
    recolor_press_start_rgba(&base, &mut out, title_cram_rgb(0x04CE));
    assert_eq!(
        out,
        vec![
            255, 219, 73, 255, //
            255, 219, 73, 128, //
            238, 238, 65, 0, //
            10, 20, 30, 255,
        ]
    );
}

#[test]
fn press_start_cycle_uses_manifest_phase_and_table_length() {
    let retail = PressStartCycle {
        main_frame_offset: 93,
        step_frames: 4,
        cram_words: vec![0; 32],
    };
    assert_eq!(retail.index(500), Some(5));
    assert_eq!(retail.index(550), Some(18));
    assert_eq!(retail.index(600), Some(30));

    assert_eq!(title_cram_rgb(0x0EEE), [255, 255, 255]);
    assert_eq!(title_cram_rgb(0x04CE), [255, 219, 73]);
}

use psiv_data::GameData;
use psiv_runtime::{Pad, Session};

fn title_view(phase: TitlePhase, ticks: u32) -> TitleView {
    TitleView {
        phase,
        ticks,
        elapsed: ticks,
        window: TitleWindow::None,
        slots: [false; 3],
        cursor: 0,
    }
}

const PAPER: [u8; 4] = [19, 23, 29, 255];
const INK: [u8; 4] = [97, 15, 200, 255];
const LIT: [u8; 4] = [97, 15, 70, 255];

fn solid(width: i32, height: i32, value: [u8; 4]) -> Sheet {
    Sheet::from_rgba(width, height, value.repeat((width * height) as usize)).unwrap()
}

fn fixture() -> TitleArt {
    let path = psiv_testkit::sandbox_pack();
    let pack = PackOverlay::base(&path);
    let data = GameData::load(&path).unwrap();
    let set = data.dialogue().unwrap();
    let cycle = TitlePaletteCycle {
        replay_frames: Vec::new(),
        press_start: PressStartCycle {
            main_frame_offset: 100,
            step_frames: 4,
            cram_words: vec![0x0eee, 0x04ce],
        },
    };
    TitleArt::load(&pack, &set, &cycle, data.sound_test(), |p| {
        let image = match p {
            "title/background.png" => solid(320, 224, [2, 4, 8, 255]),
            "title/titlebarbgtoppart.png" => solid(64, 224, [33, 64, 96, 255]),
            "title/sega_logo.png" => solid(1, 1, [60, 90, 120, 255]),
            "title/title_logo.png" => solid(1, 1, [10, 20, 30, 255]),
            "title/subtitle.png" => solid(1, 1, [87, 65, 43, 255]),
            "title/press_start.png" => solid(1, 1, [238, 238, 65, 255]),
            "title/copyright.png" => solid(1, 1, [43, 65, 87, 255]),
            "dialogue/menu_font.png" => solid(128, 48, INK),
            a if a == set.window.png => {
                let bounds = Sheet::read_indexed(&pack, p)?.bounds();
                solid(bounds.width, bounds.height, PAPER)
            }
            _ => panic!("unexpected title slot"),
        };
        Ok(image)
    })
    .unwrap()
}

fn pixel(image: &Surface, x: usize, y: usize) -> [u8; 4] {
    image.rgba().as_chunks::<4>().0[y * WIDTH + x]
}

#[test]
fn the_two_ramps_change_without_repainting_the_foreground() {
    let art = fixture();
    let draw = |ticks| {
        let sample = art.sample(&title_view(TitlePhase::Sega, ticks));
        let plane = art.draw(sample.picture).unwrap();
        assert_eq!(pixel(&plane, 96, 88), [60, 90, 120, 255]);
        (sample, sample.frame(&plane))
    };
    let (a, dark) = draw(0);
    let (b, peak) = draw(50);
    let (c, hold) = draw(75);
    assert_eq!(a.picture, b.picture);
    assert_eq!(a.picture, c.picture);
    assert_eq!(dark.pixel(96, 88), Some([0, 0, 139]));
    assert_eq!(peak.pixel(0, 0), Some([0, 0, 172]));
    assert_eq!(peak.pixel(96, 88), Some([40, 60, 137]));
    assert_eq!(hold.pixel(96, 88), Some([60, 90, 120]));
    assert_eq!(hold.pixel(0, 0), Some([0, 0, 0]));
    assert_eq!(c, draw(123).0);
}

#[test]
fn transfer_logo_and_prompt_keep_distinct_clocks_and_origins() {
    let art = fixture();
    let draw = |phase, ticks, elapsed| {
        let view = TitleView {
            elapsed,
            ..title_view(phase, ticks)
        };
        art.draw(art.sample(&view).picture).unwrap()
    };
    let strip = draw(TitlePhase::Reveal, 247, 448);
    for x in 0..WIDTH {
        assert_eq!(
            pixel(&strip, x, 223),
            if (48..112).contains(&x) {
                [33, 64, 96, 255]
            } else {
                [0; 4]
            }
        );
    }
    let full = draw(TitlePhase::Reveal, 248, 449);
    assert_eq!(pixel(&full, 88, 24), [10, 20, 30, 255]);
    assert_eq!(pixel(&full, 40, 136), [87, 65, 43, 255]);
    assert_eq!(pixel(&full, 88, 176), [2, 4, 8, 255]);
    let first = draw(TitlePhase::PressStart, 1, 103);
    assert_eq!(pixel(&first, 88, 176), [255; 4]);
    assert_eq!(pixel(&first, 96, 200), [43, 65, 87, 255]);
    assert_eq!(
        pixel(&draw(TitlePhase::PressStart, 2, 104), 88, 176),
        [255, 219, 73, 255]
    );
    assert!(draw(TitlePhase::PressStart, 6, 108) == first);
}

#[test]
fn all_windows_share_the_glyph_cuts_and_tint_only_the_selected_row() {
    let art = fixture();
    let draw = |phase, window, cursor| {
        let view = TitleView {
            window,
            cursor,
            ..title_view(phase, 0)
        };
        art.draw(art.sample(&view).picture).unwrap()
    };
    let cell = |image: &Surface, x: usize, y: usize| pixel(image, x * 8, y * 8);
    let start = draw(TitlePhase::Menu, TitleWindow::NoSave, 0);
    assert_eq!(cell(&start, 13, 12), PAPER);
    assert_eq!(cell(&start, 16, 13), LIT);
    assert_eq!(cell(&start, 16, 11), [2, 4, 8, 255]);
    for (phase, window) in [
        (TitlePhase::Menu, TitleWindow::SaveOptions),
        (TitlePhase::Slots, TitleWindow::Slots),
        (TitlePhase::EraseSlots, TitleWindow::Slots),
    ] {
        for choice in 0..3 {
            let image = draw(phase, window, choice);
            for row in 0..3 {
                assert_eq!(
                    cell(&image, 16, 11 + row * 2),
                    if choice == row { LIT } else { INK }
                );
            }
            assert_eq!(
                cell(&image, 20, 15),
                if window == TitleWindow::Slots {
                    PAPER
                } else if choice == 2 {
                    LIT
                } else {
                    INK
                }
            );
        }
    }
    for choice in 0..2 {
        let prompt = draw(TitlePhase::EraseConfirm, TitleWindow::EraseConfirm, choice);
        let yes = if choice == 0 { LIT } else { INK };
        assert_eq!(cell(&prompt, 13, 12), yes);
        assert_eq!(cell(&prompt, 17, 14), yes);
        assert_eq!(cell(&prompt, 23, 14), if choice == 1 { LIT } else { INK });
    }
    let sound = draw(TitlePhase::SoundTest, TitleWindow::SoundTest, 0);
    assert_eq!(cell(&sound, 0, 0), [0; 4]);
    for (x, y) in [(9, 2), (3, 18), (1, 9)] {
        assert_eq!(cell(&sound, x, y), PAPER);
    }
    for (x, y) in [(10, 3), (8, 19), (2, 10), (4, 11), (27, 13)] {
        assert_eq!(cell(&sound, x, y), INK);
    }
}

#[test]
fn a_missing_sound_test_track_cannot_produce_a_complete_plane() {
    let art = fixture();
    let mut view = title_view(TitlePhase::SoundTest, 0);
    view.window = TitleWindow::SoundTest;
    view.cursor = usize::MAX;
    let error = art.draw(art.sample(&view).picture).unwrap_err();
    assert!(error.0.contains("missing Sound Test track"));
}

#[test]
fn a_sparse_replay_is_selected_from_the_last_available_keyframe() {
    let temp = psiv_testkit::scratch_dir("title-replay");
    let path = temp.path();
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), path);
    let data = GameData::load(path).unwrap();
    let overlay = PackOverlay::base(path);
    let set = data.dialogue().unwrap();
    let mut cycle = data.title_palette_cycle().unwrap().clone();
    cycle.replay_frames = vec![7, 9, 13];
    for key in [7, 13] {
        let folder = path.join(format!("title/replay/frame_{key}"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("sega_logo.png"), b"synthetic").unwrap();
    }
    let art = TitleArt::load(&overlay, &set, &cycle, data.sound_test(), |name| {
        Ok(match name {
            "title/sega_logo.png" => solid(1, 1, [2; 4]),
            "title/replay/frame_7/sega_logo.png" => solid(1, 1, [7; 4]),
            "title/replay/frame_13/sega_logo.png" => solid(1, 1, [13; 4]),
            name => Sheet::read_indexed(&overlay, name)?,
        })
    })
    .unwrap();
    for (tick, intensity) in [(10, 7), (13, 13), (6, 2), (7, 7), (9, 7), (24, 13)] {
        let layer = art
            .draw(art.sample(&title_view(TitlePhase::Sega, tick)).picture)
            .unwrap();
        assert_eq!(pixel(&layer, 96, 88), [intensity; 4]);
    }
    assert!(TitleArt::indexed(&overlay, &set, &cycle, data.sound_test()).is_err());
}

#[test]
fn the_sandbox_title_covers_a_full_frame_and_rendering_does_not_drive_it() {
    let pack = psiv_testkit::sandbox_pack();
    let data = GameData::load(&pack).unwrap();
    let renderer = crate::software::Renderer::load(&data, &PackOverlay::base(&pack)).unwrap();
    let mut session = Session::start(data).power_on().unwrap();
    for _ in 0..480 {
        session.frame(Pad::NEUTRAL);
    }
    let before = session.title().unwrap();
    let first = renderer.render(&session).unwrap();
    first.covered(Rect::new(0, 0, 320, 224)).unwrap();
    assert!(first == renderer.render(&session).unwrap());
    assert_eq!(before, session.title().unwrap());
    assert_eq!(before.elapsed, 480);
}
