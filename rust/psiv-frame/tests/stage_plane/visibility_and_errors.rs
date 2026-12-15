use psiv_core::{PresentationOp, SceneOp};
use psiv_data::color::IndexLayout;
use psiv_data::{BattleFiles, GameData};
use psiv_frame::battle::setup::BattleSetup;
use psiv_frame::battle::stage::Stage;
use psiv_frame::display::PresentationStyle;
use psiv_frame::presenter::PresentationState;
use psiv_frame::scene::planes::{PlaneStatus, SceneArt, SceneArtSource};
use psiv_frame::software::{ArtError, RenderResidency};
use psiv_frame::stage_plane::{HostArtSource, StagePlane};
use psiv_frame::surface::Sheet;
use psiv_frame::text_plane::{TextFont, TextFontSource};
use psiv_frame::window_plane::{WindowLineOverrides, WindowPlane};
use psiv_frame::{HEIGHT, WIDTH};
use psiv_runtime::{
    BattleStart, DialogueAction, DialogueSignal, Frame as RuntimeFrame, Pad, Session,
};
use serde_json::json;

use crate::{
    SYNTH_PIC_ART, SYNTH_PIC_SOURCE, SYNTH_PIC_TILE, SandboxPictures, build_cutscene_pack,
    observe_synthetic_frame, pixel, sandbox_copy, send_scene_ops, static_battle_view,
};

struct FallbackModSource {
    fallback_panel_color: [u8; 4],
    fail_pictures: bool,
    panel_calls: usize,
    sheet_calls: usize,
}

impl SceneArtSource for FallbackModSource {
    fn load_scene_art(
        &mut self,
        path: &str,
        _layout: IndexLayout,
        _prefer_live: bool,
    ) -> Result<Option<SceneArt>, ArtError> {
        self.panel_calls += 1;
        if path == "presentation/mod_webp_panel.webp" {
            let sheet =
                Sheet::from_rgba(320, 224, self.fallback_panel_color.repeat(WIDTH * HEIGHT))
                    .expect("sheet");
            Ok(Some(SceneArt::Baked(sheet)))
        } else if self.fail_pictures {
            Err(ArtError(format!("unreadable art {path}")))
        } else {
            Ok(None)
        }
    }
}

impl TextFontSource for FallbackModSource {
    fn load_text_font(&mut self, _path: &str) -> Result<Option<TextFont>, ArtError> {
        Ok(None)
    }
}

impl HostArtSource for FallbackModSource {
    fn load_sheet(&mut self, path: &str) -> Result<Sheet, ArtError> {
        self.sheet_calls += 1;
        Err(ArtError(format!("missing mod sheet {path}")))
    }
}

#[test]
fn shared_visibility_hides_window_and_picture_across_static_fixture_and_drops_battle_residency() {
    let (_dir, overlay) = build_cutscene_pack("stage-plane-visibility", false);
    let data = GameData::load_overlay(&overlay).expect("sandbox data");
    let files = BattleFiles::load_overlay(&overlay).expect("battle files");
    let assets = SandboxPictures::new(overlay.clone());
    let mut session = Session::start(data).field().expect("field boots");
    session.enable_battles(&files).expect("battles enable");

    let stage = Stage::load(&overlay, session.runtime().dialogue_pack()).expect("stage loads");
    let mut state = PresentationState::default();
    state.set_stage(stage);
    assert!(state.configure_manifest(&overlay).is_empty());
    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }

    let mut stage_plane = StagePlane::new();
    stage_plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .expect("stage plane configures");
    let mut window_plane = WindowPlane::default();
    let _ = window_plane.configure(session.runtime().dialogue_pack(), &overlay, |path| {
        Sheet::read_rgba(&overlay, path).ok()
    });
    let mut source = &overlay;
    let overrides = WindowLineOverrides::default();

    // Active field camp window + scene panel + plane-A picture are all visible.
    assert!(session.open_camp_menu());
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::LoadArt {
                rom_addr: SYNTH_PIC_ART,
                tile: SYNTH_PIC_TILE,
            },
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: SYNTH_PIC_SOURCE,
                destination_ram: 0xFFFF_8000,
            }),
            SceneOp::PanelCreate(1),
            SceneOp::DmaPlanes,
        ],
    );
    assert!(!state.hides_window_plane(&session));
    assert!(!state.hides_field_plane(&session));

    assert!(matches!(
        window_plane
            .sync_for_state(&state, &session, &overrides, |path| {
                Sheet::read_rgba(&overlay, path).ok()
            })
            .status,
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert!(matches!(
        stage_plane
            .sync_stage(
                &state,
                &session,
                PresentationStyle::Retail,
                &overlay,
                &mut source,
            )
            .status,
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert!(matches!(
        stage_plane
            .sync_picture(&state, &session, &mut source)
            .status,
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert_eq!(stage_plane.residency().panels.images, 1);
    assert_eq!(stage_plane.residency().picture.images, 1);

    // Static battle fixture (`session.battle_active() == false`,
    // `state.battle_active() == true`): hides BOTH WindowPlane and PicturePlane
    // and drops all cutscene/picture residency.
    let setup = BattleSetup::from_start(&files, session.runtime(), BattleStart::Encounter(0))
        .expect("battle setup");
    state
        .begin_battle_fixture(&assets, Some(&session), &setup, static_battle_view(&setup))
        .expect("static fixture starts");
    assert!(!session.battle_active());
    assert!(state.battle_active());
    assert!(state.hides_window_plane(&session));
    assert!(state.hides_field_plane(&session));

    assert!(matches!(
        window_plane
            .sync_for_state(&state, &session, &overrides, |path| {
                Sheet::read_rgba(&overlay, path).ok()
            })
            .status,
        PlaneStatus::Hidden
    ));
    assert!(matches!(
        stage_plane
            .sync_stage(
                &state,
                &session,
                PresentationStyle::Retail,
                &overlay,
                &mut source,
            )
            .status,
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert!(matches!(
        stage_plane
            .sync_picture(&state, &session, &mut source)
            .status,
        PlaneStatus::Hidden
    ));
    assert_eq!(
        stage_plane.residency(),
        RenderResidency::default(),
        "entering battle must drop all cutscene and picture residency"
    );

    // Leaving battle restores field, picture, cutscene, and window planes cleanly.
    let replacement = Stage::load(&overlay, session.runtime().dialogue_pack()).expect("stage");
    state.set_stage(replacement);
    assert!(!state.hides_window_plane(&session));
    assert!(!state.hides_field_plane(&session));
    assert!(matches!(
        window_plane
            .sync_for_state(&state, &session, &overrides, |path| {
                Sheet::read_rgba(&overlay, path).ok()
            })
            .status,
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert!(matches!(
        stage_plane
            .sync_stage(
                &state,
                &session,
                PresentationStyle::Retail,
                &overlay,
                &mut source,
            )
            .status,
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert!(matches!(
        stage_plane
            .sync_picture(&state, &session, &mut source)
            .status,
        PlaneStatus::Ready { changed: true, .. }
    ));

    // Entering Title hides both WindowPlane and PicturePlane and drops picture residency.
    session.start_title();
    assert!(state.hides_window_plane(&session));
    assert!(state.hides_field_plane(&session));
    assert!(matches!(
        stage_plane
            .sync_picture(&state, &session, &mut source)
            .status,
        PlaneStatus::Hidden
    ));
    assert_eq!(stage_plane.residency().picture.images, 0);
}

#[test]
fn host_art_source_baked_mod_fallback_error_latches_and_hidden_memoization() {
    let (_dir, overlay) = sandbox_copy("stage-plane-host-source");
    let data = GameData::load_overlay(&overlay).expect("data loads");
    let assets = SandboxPictures::new(overlay.clone());
    let session = Session::start(data).field().expect("field boots");
    let mut state = PresentationState::default();
    state.register_panel(7);
    state.register_picture(SYNTH_PIC_SOURCE, (SYNTH_PIC_ART, SYNTH_PIC_TILE));
    let _ = state.enter_field(&session);

    let mut plane = StagePlane::new();
    plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .expect("stage plane configures");
    plane.register_panel(
        7,
        "presentation/mod_webp_panel.webp".into(),
        IndexLayout::Line(0),
    );
    plane.register_picture(
        SYNTH_PIC_SOURCE,
        (SYNTH_PIC_ART, SYNTH_PIC_TILE),
        (8, 16),
        "presentation/missing_pic.png".into(),
    );

    // Panel 7 (baked mod sheet) + SceneWindow (failing strip) + failing picture.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![
            SceneOp::LoadArt {
                rom_addr: SYNTH_PIC_ART,
                tile: SYNTH_PIC_TILE,
            },
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: SYNTH_PIC_SOURCE,
                destination_ram: 0xFFFF_8000,
            }),
            SceneOp::PanelCreate(7),
            SceneOp::Presentation(PresentationOp::WindowCreate { render_mode: 1 }),
            SceneOp::DmaPlanes,
        ],
    );

    let mut source = FallbackModSource {
        fallback_panel_color: [12, 188, 240, 255],
        fail_pictures: true,
        panel_calls: 0,
        sheet_calls: 0,
    };
    let pic_err = plane.sync_picture(&state, &session, &mut source);
    assert!(matches!(pic_err.status, PlaneStatus::Hidden));
    assert!(!pic_err.diagnostics.errors.is_empty());
    assert_eq!(source.panel_calls, 1);

    let outcome = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert_eq!(source.panel_calls, 2);
    assert_eq!(source.sheet_calls, 1);
    assert!(!outcome.diagnostics.errors.is_empty());
    match outcome.status {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed);
            assert_eq!(pixel(surface.rgba(), 100, 100), [12, 188, 240, 255]);
        }
        PlaneStatus::Hidden => panic!("fallback baked mod panel must still draw"),
    }

    // Triggering RedFlash forces a re-compose while `window_load_failed` stays
    // latched so `load_sheet` is NOT spammed again.
    let mut flash = RuntimeFrame::default();
    flash.signals = vec![DialogueSignal::Action(DialogueAction::ZioEyesRed)];
    observe_synthetic_frame(&mut state, &session, &assets, flash);
    let after_flash = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(matches!(
        after_flash.status,
        PlaneStatus::Ready { changed: true, .. }
    ));
    assert!(after_flash.diagnostics.errors.is_empty());
    assert_eq!(source.sheet_calls, 1);

    // `invalidate` drops all residency and resets failure latches cleanly.
    plane.invalidate();
    assert_eq!(plane.residency(), RenderResidency::default());
    assert!(!plane.has_stage_surface());
    let after_inv = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(!after_inv.diagnostics.errors.is_empty());
    assert_eq!(source.sheet_calls, 2);

    // Hidden-key memoization: when ONLY a failing layer is active (SceneWindow
    // with failing strip, panels/flash cleared), first sync reports the error
    // and returns Hidden; stationary repeat returns Hidden with zero error spam.
    send_scene_ops(
        &mut state,
        &session,
        &assets,
        vec![SceneOp::PanelDestroyAll],
    );
    for _ in 0..8 {
        observe_synthetic_frame(&mut state, &session, &assets, RuntimeFrame::default());
    }
    plane.invalidate();
    let hidden_first = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(matches!(hidden_first.status, PlaneStatus::Hidden));
    assert!(!hidden_first.diagnostics.errors.is_empty());
    assert_eq!(source.sheet_calls, 3);

    let hidden_repeat = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(matches!(hidden_repeat.status, PlaneStatus::Hidden));
    assert!(hidden_repeat.diagnostics.errors.is_empty());
    assert_eq!(source.sheet_calls, 3);
}

#[test]
fn manifest_errors_missing_assets_and_non_drawable_battle_stage_fail_softly() {
    let (dir, overlay) = sandbox_copy("stage-plane-errors");
    let data = GameData::load_overlay(&overlay).expect("data");
    let files = BattleFiles::load_overlay(&overlay).expect("battle files");
    let assets = SandboxPictures::new(overlay.clone());
    let mut session = Session::start(data).field().expect("field");
    session.enable_battles(&files).expect("battles");

    // 1. Valid manifest referencing absent PNGs reports non-fatal diagnostics.
    let pres = dir.path().join("presentation");
    std::fs::create_dir_all(&pres).expect("pres dir");
    let missing_assets = json!({
        "panels": [
            { "id": 1, "png": "presentation/no_such_panel.png", "art_tile_a": 0, "art_tile_b": 65535 }
        ],
        "scene_pictures": [
            {
                "source_rom_addr": "0x00123400",
                "art": "0x00120000",
                "art_tile": 0,
                "png": "presentation/no_such_pic.png"
            }
        ]
    });
    std::fs::write(
        pres.join("panels.json"),
        serde_json::to_vec_pretty(&missing_assets).expect("json"),
    )
    .expect("write missing manifest");

    let mut plane = StagePlane::new();
    let diag = plane
        .configure_with_diagnostics(session.runtime().dialogue_pack(), &overlay)
        .expect("missing pngs are non-fatal");
    assert_eq!(diag.errors.len(), 2);

    // 2. Malformed `presentation/panels.json` returns Err(ArtError) while
    // keeping dialogue/title configured cleanly.
    std::fs::write(pres.join("panels.json"), b"{ not valid json").expect("corrupt manifest");
    assert!(
        plane
            .configure_with_diagnostics(session.runtime().dialogue_pack(), &overlay)
            .is_err()
    );
    assert_eq!(plane.residency(), RenderResidency::default());

    // 3. Active battle stage with no loaded view (`!stage.drawable()`) hides cleanly.
    let setup = BattleSetup::from_start(&files, session.runtime(), BattleStart::Encounter(0))
        .expect("setup");
    let mut stage = Stage::load(&overlay, session.runtime().dialogue_pack()).expect("stage");
    stage.begin(&assets, &setup).expect("begin");
    assert!(stage.active());
    assert!(!stage.drawable());

    let mut state = PresentationState::default();
    state.set_stage(stage);
    let mut source = &overlay;
    let outcome = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(matches!(outcome.status, PlaneStatus::Hidden));
    assert!(!plane.has_stage_surface());
}
