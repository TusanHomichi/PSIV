//! Discriminating synthetic unit tests for immutable battle composition:
//! - defeat-hold `display_off` timing on tick 0 (`BattleDriver::Session`,
//!   no field display) vs ticks >= 1 (`BattleDriver::GameOverHold`,
//!   field display);
//! - `PresentationStyle` forwarding on battle cover draws (`Retail` vs
//!   `ReduceFlashes`).

use psiv_data::color::cram_rgb;
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_runtime::{CramView, Session};

use super::{DisplayOverlays, PresentationStyle, apply_battle_cover_visual, compose_battle_frame};
use crate::battle::art::Pictures;
use crate::battle::stage::Stage;
use crate::display::{cram_transition_color, rgba_f32_to_u8};
use crate::frame::{Frame, HEIGHT, Rect, WIDTH};
use crate::surface::{Sheet, Surface};
use crate::transitions::{
    PALETTE_LEVELS, Transition, TransitionColor, TransitionGeometry, TransitionKind,
    TransitionVisual,
};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

struct LenientSandboxPictures(PackOverlay);

impl Pictures for LenientSandboxPictures {
    fn sheet(&self, path: &str) -> Result<Sheet, String> {
        self.0.sheet(path)
    }

    fn invalid_art(&self, _error: String) -> Result<(), String> {
        Ok(())
    }

    fn unknown_colour(&self, _path: &str) -> Result<(), String> {
        Ok(())
    }
}

fn dark_cram(live: bool, display: bool, backdrop: u16) -> CramView {
    let mut cram = CramView {
        live,
        display,
        ..CramView::default()
    };
    cram.words[0] = backdrop;
    cram
}

fn prepared_sandbox_stage() -> Stage {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).expect("sandbox game data loads");
    let mut session = Session::start(data).field().expect("sandbox field boots");
    let files = BattleFiles::load_overlay(&overlay).expect("sandbox battle files load");
    session
        .enable_battles(&files)
        .expect("sandbox battles enable");
    let assets = LenientSandboxPictures(overlay.clone());
    let mut stage = Stage::load(&overlay, session.runtime().dialogue_pack())
        .expect("sandbox battle stage loads");
    let start = session.debug_battle(0);
    let step = stage.observe_battle_frame(&assets, &session, start);
    assert!(step.updated && step.error.is_none());
    stage
}

#[test]
fn defeat_hold_display_off_skips_first_tick_and_overrides_subsequent_hold_ticks() {
    let backdrop = 0x000E;
    let backdrop_rgb = cram_rgb(backdrop);
    assert_ne!(backdrop_rgb, [0, 0, 0]);

    let dark_live = dark_cram(true, false, backdrop);
    let lit_live = dark_cram(true, true, backdrop);
    let dark_unlive = dark_cram(false, false, backdrop);

    // Negative control: fade_frame == 0 ran under BattleDriver::Session
    // (no field display), so display_off must stay hidden.
    assert_eq!(
        DisplayOverlays::defeat_hold(0, &dark_live).display_off,
        None
    );
    // Positive control: fade_frame >= 1 runs under BattleDriver::GameOverHold
    // (field display), so live disabled display shows CRAM[0].
    assert_eq!(
        DisplayOverlays::defeat_hold(1, &dark_live).display_off,
        Some(backdrop_rgb)
    );
    assert_eq!(
        DisplayOverlays::defeat_hold(13, &dark_live).display_off,
        Some(backdrop_rgb)
    );
    // Controls: enabled display or non-live CRAM never blank on any hold tick.
    assert_eq!(DisplayOverlays::defeat_hold(0, &lit_live).display_off, None);
    assert_eq!(DisplayOverlays::defeat_hold(1, &lit_live).display_off, None);
    assert_eq!(
        DisplayOverlays::defeat_hold(1, &dark_unlive).display_off,
        None
    );

    // End-to-end immutable battle composition over a real drawable sandbox Stage:
    let stage = prepared_sandbox_stage();
    let clocks_before = stage.overlay_clocks();
    let mut raw = Surface::default();
    stage.draw(&mut raw).expect("stage draws");

    // Tick 0 with dark live CRAM draws the battle stage (not the backdrop fill).
    let tick0 = compose_battle_frame(
        &stage,
        Some(Transition::new(TransitionKind::SceneFadeOut)),
        Some((0, &dark_live)),
        PresentationStyle::Retail,
    )
    .expect("tick 0 defeat hold draws stage");
    tick0.covered(FULL).unwrap();
    assert_eq!(tick0.rgb(), raw.layer().rgb());
    assert!(
        tick0
            .rgb()
            .as_chunks::<3>()
            .0
            .iter()
            .any(|&px| px != backdrop_rgb),
        "tick 0 must not blank to display_off backdrop"
    );

    // Tick 1 with dark live CRAM and an active SceneFadeOut cover (age 1) fills
    // the entire surface with CRAM[0], proving DISPLAY_OFF_Z > CoverPlane::Scene.
    let mut fade_tick1 = Transition::new(TransitionKind::SceneFadeOut);
    fade_tick1.tick();
    let tick1_dark = compose_battle_frame(
        &stage,
        Some(fade_tick1),
        Some((1, &dark_live)),
        PresentationStyle::Retail,
    )
    .expect("tick 1 dark defeat hold draws display_off");
    tick1_dark.covered(FULL).unwrap();
    assert!(
        tick1_dark
            .rgb()
            .as_chunks::<3>()
            .0
            .iter()
            .all(|&px| px == backdrop_rgb),
        "tick 1 with live disabled display must fill with CRAM[0]"
    );
    assert_ne!(tick1_dark.rgb(), tick0.rgb());

    // Negative control: tick 1 with display enabled draws the 6/7 darkened stage,
    // NOT the backdrop fill.
    let tick1_lit = compose_battle_frame(
        &stage,
        Some(fade_tick1),
        Some((1, &lit_live)),
        PresentationStyle::Retail,
    )
    .expect("tick 1 lit defeat hold draws faded stage");
    let expected_lit: Vec<u8> = raw
        .layer()
        .rgb()
        .iter()
        .map(|&b| ((u16::from(b) * 6 + 3) / 7) as u8)
        .collect();
    assert_eq!(tick1_lit.rgb(), expected_lit);
    assert_ne!(tick1_lit.rgb(), tick1_dark.rgb());
    assert_eq!(stage.overlay_clocks(), clocks_before);
}

#[test]
fn battle_cover_draw_honors_presentation_style_for_bright_cram_and_keeps_black_unchanged() {
    let base_rgb = [20u8, 40, 60];
    let mut base = Frame::new();
    base.fill(base_rgb);

    // 1. Positive control: bright full-screen CRAM flash attenuates under ReduceFlashes.
    let bright_flash = TransitionVisual {
        color: TransitionColor::Cram(0x0EEE),
        level: PALETTE_LEVELS,
        geometry: TransitionGeometry::Full,
    };
    let mut retail_frame = base.clone();
    apply_battle_cover_visual(&mut retail_frame, bright_flash, PresentationStyle::Retail);
    // At level 7 the retail colour ramps in psiv_data::color end at 0xEE.
    assert_eq!(retail_frame.pixel(10, 10), Some([0xEE; 3]));

    let mut reduced_frame = base.clone();
    apply_battle_cover_visual(
        &mut reduced_frame,
        bright_flash,
        PresentationStyle::ReduceFlashes,
    );
    let src = rgba_f32_to_u8(cram_transition_color(
        cram_rgb(0x0EEE),
        PresentationStyle::ReduceFlashes,
    ));
    assert!(src[3] < 255, "ReduceFlashes must attenuate bright white");
    let expected_reduced = [0, 1, 2].map(|c| {
        let a = u16::from(src[3]);
        ((u16::from(src[c]) * a + u16::from(base_rgb[c]) * (255 - a) + 127) / 255) as u8
    });
    assert_eq!(reduced_frame.pixel(10, 10), Some(expected_reduced));
    assert_ne!(reduced_frame.rgb(), retail_frame.rgb());
    assert_ne!(reduced_frame.rgb(), base.rgb());

    // 2. Negative control: dark CRAM cover (luma <= 0.60) stays opaque under ReduceFlashes.
    let dark_flash = TransitionVisual {
        color: TransitionColor::Cram(0x0002),
        level: PALETTE_LEVELS,
        geometry: TransitionGeometry::Full,
    };
    let mut dark_retail = base.clone();
    let mut dark_reduced = base.clone();
    apply_battle_cover_visual(&mut dark_retail, dark_flash, PresentationStyle::Retail);
    apply_battle_cover_visual(
        &mut dark_reduced,
        dark_flash,
        PresentationStyle::ReduceFlashes,
    );
    assert_eq!(dark_retail.rgb(), dark_reduced.rgb());
    assert_eq!(dark_reduced.pixel(10, 10), Some(cram_rgb(0x0002)));

    // 3. Negative control: black SceneFadeOut ramp and solid black stay identical across styles.
    let mut fade = Transition::new(TransitionKind::SceneFadeOut);
    fade.tick();
    let mid_visual = fade.visual().expect("age 1 SceneFadeOut has visual");
    let mut mid_retail = base.clone();
    let mut mid_reduced = base.clone();
    apply_battle_cover_visual(&mut mid_retail, mid_visual, PresentationStyle::Retail);
    apply_battle_cover_visual(
        &mut mid_reduced,
        mid_visual,
        PresentationStyle::ReduceFlashes,
    );
    assert_eq!(mid_retail.rgb(), mid_reduced.rgb());
    assert_ne!(mid_reduced.rgb(), base.rgb());
}
