//! Optional oracle comparisons for whole-frame composition through
//! [`PresentationState`], [`RenderCaches`] and [`Renderer::compose_frame`]
//! without Godot or a display (#886).
//!
//! Runs all 72 certification pairs through the same observer and compositor.
//! The staff roll and scrolling credits also have lifecycle checks.
//!
//! Local ROM-derived packs (`PSIV_RUNTIME_PACK`) and pinned oracle frames
//! (`PSIV_ORACLE_ROOT`) are optional: missing files skip only the unavailable
//! local input and emit explicit counts/paths (set `PSIV_REQUIRE_ORACLE=1` to
//! fail on any missing local pack or oracle capture). Every present capture is
//! checked against its pinned PNG SHA-256, its decoded RGB24 `FrameReceipt`
//! when recorded, `rmse == 0.0` over the exact certified region,
//! and corner/interior 1-bit perturbation controls.

#[path = "support/camp_root_fixture.rs"]
mod camp_root_fixture;
#[path = "support/camp_root_ordinary.rs"]
mod camp_root_ordinary;
#[path = "support/compose_verify.rs"]
mod compose_verify;
#[path = "support/sandbox_pictures.rs"]
mod sandbox_pictures;

#[path = "oracle_compose/battle.rs"]
mod battle;
#[path = "oracle_compose/battle_entry_and_menus.rs"]
mod battle_entry_and_menus;
#[path = "oracle_compose/boot_and_camp.rs"]
mod boot_and_camp;
#[path = "oracle_compose/cutscenes_and_field.rs"]
mod cutscenes_and_field;
#[path = "oracle_compose/eclipse_torch.rs"]
mod eclipse_torch;

use std::collections::BTreeSet;

use compose_verify::{ComposeHost, PairPin, VerifyReport, verify_pair};
use psiv_core::StepFrames;
use psiv_data::color::cram_rgb;
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::software::{RenderOptions, Renderer};
use psiv_frame::{Frame, Rect};
use psiv_runtime::{Pad, RetailPace, scene_fixture};

fn white_rgb() -> [u8; 3] {
    cram_rgb(0x0EEE)
}

fn rect_has_non_color(frame: &Frame, rect: Rect, color: [u8; 3]) -> bool {
    (rect.y..rect.y + rect.height).any(|y| {
        (rect.x..rect.x + rect.width).any(|x| {
            frame
                .pixel(x as usize, y as usize)
                .is_some_and(|p| p != color)
        })
    })
}

fn frame_is_solid(frame: &Frame, rect: Rect, color: [u8; 3]) -> bool {
    frame.covered(rect).is_ok() && !rect_has_non_color(frame, rect, color)
}

fn distinct_rgb_count(frame: &Frame, rect: Rect, cap: usize) -> usize {
    let mut seen = BTreeSet::new();
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            if let Some(pixel) = frame.pixel(x as usize, y as usize) {
                seen.insert(pixel);
                if seen.len() >= cap {
                    return seen.len();
                }
            }
        }
    }
    seen.len()
}

#[derive(Clone, Copy)]
struct SceneRun {
    event: u16,
    event_frame: u32,
    use_retail_pace: bool,
    enable_battles: bool,
}

fn run_scene_pairs(
    suite: &'static str,
    data: &GameData,
    overlay: &PackOverlay,
    renderer: &Renderer,
    run: SceneRun,
    pairs: &[PairPin],
) -> VerifyReport {
    run_scene_pairs_with(suite, data, overlay, renderer, run, pairs, |_, _| {})
}

fn run_scene_pairs_with<F>(
    suite: &'static str,
    data: &GameData,
    overlay: &PackOverlay,
    renderer: &Renderer,
    run: SceneRun,
    pairs: &[PairPin],
    mut on_tick: F,
) -> VerifyReport
where
    F: FnMut(u32, &mut ComposeHost),
{
    let files = run
        .enable_battles
        .then(|| BattleFiles::load_overlay(overlay).unwrap());
    let build = || {
        let mut session = scene_fixture(data.clone(), run.event, StepFrames::default())
            .unwrap_or_else(|| panic!("scene fixture {:#06x} missing", run.event))
            .unwrap_or_else(|err| panic!("scene fixture {:#06x} failed: {err}", run.event));
        if let Some(files) = files.as_ref() {
            session.enable_battles(files).unwrap();
        }
        (
            ComposeHost::new(session, data, overlay, run.enable_battles),
            RetailPace::default(),
        )
    };
    let (mut host, mut pace) = build();
    let (mut skip, mut skip_pace) = build();

    let max_tick = pairs.iter().map(|p| p.tick).max().unwrap_or(0);
    let mut report = VerifyReport::new(suite);
    for step in 1..max_tick {
        let token = host.state.begin_tick(Some(host.session.activity()));
        let skip_token = skip.state.begin_tick(Some(skip.session.activity()));
        if step == run.event_frame {
            let already_running = host
                .session
                .runtime()
                .scene_event()
                .is_some_and(|running| running.0 == run.event);
            if !already_running {
                assert!(host.session.debug_start_event(run.event));
                let _ = host.state.start_debug_scene(&host.session, run.event);
                assert!(skip.session.debug_start_event(run.event));
                let _ = skip.state.start_debug_scene(&skip.session, run.event);
            }
        }
        let frame = if run.use_retail_pace {
            pace.field_frame(&mut host.session)
        } else {
            host.session.frame(Pad::NEUTRAL)
        };
        let skip_frame = if run.use_retail_pace {
            skip_pace.field_frame(&mut skip.session)
        } else {
            skip.session.frame(Pad::NEUTRAL)
        };
        let _ = host
            .state
            .observe_frame(token, &host.session, frame, overlay);
        let _ = skip
            .state
            .observe_frame(skip_token, &skip.session, skip_frame, overlay);

        let tick = step + 1;
        // Periodically exercise intermediate draws on the primary host while the
        // skip host never renders until a target tick.
        if step % 64 == 0 {
            host.compose_once(renderer, overlay, RenderOptions::default(), suite);
        }

        on_tick(tick, &mut host);

        for pair in pairs.iter().filter(|p| p.tick == tick) {
            let drawn =
                host.compose_shot(&mut skip, renderer, overlay, RenderOptions::default(), pair);
            report.record(pair, verify_pair(pair, &drawn));
        }
    }
    assert_eq!(report.checked, pairs.len());

    host.assert_unobserved_refused(renderer, overlay, RenderOptions::default(), suite);
    report
}

/// Check the pair census even on a checkout without local captures.
#[test]
fn all_72_certification_pairs_are_unique_and_pinned() {
    let groups: &[&[PairPin]] = &[
        std::slice::from_ref(&battle::BATTLE_0X88),
        battle::STATUS,
        battle::COMMAND,
        battle::FUSION,
        battle::ATTACK,
        battle::PREEMPTIVE,
        std::slice::from_ref(&boot_and_camp::TITLE_PAIR),
        boot_and_camp::OPENING_PAIRS,
        std::slice::from_ref(&boot_and_camp::CAMP_ROOT_PAIR),
        cutscenes_and_field::RIKA_PAIRS,
        cutscenes_and_field::RYKROS_PAIRS,
        cutscenes_and_field::ENDING_PAIRS,
        cutscenes_and_field::ANGER_PAIRS,
        cutscenes_and_field::RECOVERY_PAIRS,
        cutscenes_and_field::ZIO_PAIRS,
        eclipse_torch::TORCH_PAIRS,
        battle_entry_and_menus::EVENT_7D_PAIRS,
        battle_entry_and_menus::ENCOUNTER_8A_PAIRS,
        battle_entry_and_menus::SHIP_MENU_PAIRS,
        battle_entry_and_menus::TELEPORT_TOWNS_PAIRS,
        battle_entry_and_menus::TELEPORT_MESSAGE_PAIRS,
        battle_entry_and_menus::TELEPORT_CLOSE_PAIRS,
    ];

    let mut names = BTreeSet::new();
    let mut rgb_pinned = 0usize;
    for group in groups {
        for pair in *group {
            assert!(
                names.insert(pair.name),
                "duplicate certified pair in oracle_compose: {}",
                pair.name
            );
            assert!(
                pair.rect.x != 1 && pair.rect.y != 1,
                "{} unexpected shell-edge crop",
                pair.name
            );
            assert_eq!(pair.sha.len(), 64, "{} PNG SHA-256 length", pair.name);
            if let Some(rgb) = pair.rgb_sha {
                assert_eq!(rgb.len(), 64, "{} RGB24 SHA-256 length", pair.name);
                rgb_pinned += 1;
            }
        }
    }
    assert_eq!(names.len(), 72, "all 72 certified pairs");
    assert_eq!(
        rgb_pinned, 31,
        "all 31 previously committed RGB24 digest pins must be checked"
    );

    // Sanity-check VerifyReport accounting (no false credit on unavailable pairs).
    let mut report = VerifyReport::new("manifest-self-check");
    report.record(
        &boot_and_camp::TITLE_PAIR,
        compose_verify::PairOutcome::UnavailableOracle,
    );
    assert_eq!(report.checked, 1);
    assert_eq!(report.compared(), 0);
    assert_eq!(report.unavailable.len(), 1);
}
