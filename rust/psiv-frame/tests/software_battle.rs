//! Session-driven battle presenter contract against the committed MIT sandbox
//! pack (no ROM or private inputs required):
//!
//! - entry sweep loading, repeated loads without rebuild, and load-to-battle
//!   handoff on a real `Session`;
//! - exact repeat draws and skipped-draw equivalence without mutating the
//!   session or advancing clocks;
//! - normal battle close (RUN escape), surface invalidation and clean restart
//!   on the same reused `Stage` (including direct start without a load phase);
//! - missing battle pack and unpresentable start abort paths.

use std::cell::RefCell;

use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::battle::art::Pictures;
use psiv_frame::battle::stage::{BattleDriver, BattleEntered, Stage};
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::{HEIGHT, Rect, WIDTH};
use psiv_runtime::{BattleStart, Button, Pad, Session};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

/// Interactive-style asset source matching `psiv-godot`'s `PackAssets`
/// policy: decodes indexed PNGs from `packs/sandbox` while recording mod-pack
/// geometry/palette diagnostics (sandbox `00_Meadow.png` is 320x160 and
/// `slime.png` uses non-CRAM RGB values) without aborting the stage.
struct SandboxPictures {
    overlay: PackOverlay,
    diagnostics: RefCell<Vec<String>>,
}

impl SandboxPictures {
    fn new(overlay: PackOverlay) -> Self {
        Self {
            overlay,
            diagnostics: RefCell::new(Vec::new()),
        }
    }
}

impl Pictures for SandboxPictures {
    fn sheet(&self, path: &str) -> Result<Sheet, String> {
        self.overlay.sheet(path)
    }

    fn invalid_art(&self, error: String) -> Result<(), String> {
        self.diagnostics.borrow_mut().push(error);
        Ok(())
    }

    fn unknown_colour(&self, path: &str) -> Result<(), String> {
        self.diagnostics
            .borrow_mut()
            .push(format!("unknown_colour:{path}"));
        Ok(())
    }
}

fn sandbox_session(enable_battles: bool) -> (PackOverlay, Session) {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).expect("sandbox game data loads");
    let mut session = Session::start(data).field().expect("sandbox field boots");
    if enable_battles {
        let files = BattleFiles::load_overlay(&overlay).expect("sandbox battle files load");
        session
            .enable_battles(&files)
            .expect("sandbox battles enable");
    }
    (overlay, session)
}

fn session_snapshot(session: &Session) -> (u16, u32, bool, bool) {
    (
        session.main_frame_count(),
        session.runtime().rng_seed(),
        session.battle_active(),
        session.runtime().battle_load_view().is_some(),
    )
}

#[test]
fn sandbox_session_encounter_entry_handoff_repeat_draw_escape_and_restart() {
    let (overlay, mut session) = sandbox_session(true);
    let assets = SandboxPictures::new(overlay.clone());
    let mut stage = Stage::load(&overlay, session.runtime().dialogue_pack())
        .expect("sandbox battle stage loads");

    // Run a parallel session that skips intermediate draws as an equivalence control.
    let (skip_overlay, mut skip_session) = sandbox_session(true);
    let skip_assets = SandboxPictures::new(skip_overlay.clone());
    let mut skip_stage = Stage::load(&skip_overlay, skip_session.runtime().dialogue_pack())
        .expect("second sandbox battle stage loads");

    assert_eq!(stage.driver(Some(&session)), BattleDriver::Field);
    assert!(!stage.active());
    assert!(!stage.drawable());

    session.debug_encounter_entry(0);
    skip_session.debug_encounter_entry(0);

    let mut load_frames = 0usize;
    let mut handed_off = false;
    let mut surface = Surface::default();
    let mut repeat = Surface::default();
    let mut first_load_pixels = Vec::new();
    let mut settled_load_pixels = Vec::new();
    let mut ready_pixels = Vec::new();

    // Advance from encounter entry through load sweep, handoff, and opening until command ready.
    for _ in 0..240 {
        let frame = session.frame(Pad::NEUTRAL);
        let saw_load = session.runtime().battle_load_view().is_some();
        let saw_battle = frame.battle.is_some();
        let step = stage.observe_session(&assets, &session, frame.battle, frame.game_over);
        assert_eq!(step.fault, None);
        assert_eq!(step.error, None);
        assert!(!step.abort_battle);
        assert!(!step.closed);

        // Advance the skipped-draw control identically without calling draw().
        let skip_frame = skip_session.frame(Pad::NEUTRAL);
        let skip_step = skip_stage.observe_session(
            &skip_assets,
            &skip_session,
            skip_frame.battle,
            skip_frame.game_over,
        );
        assert_eq!(skip_step, step);

        if saw_load {
            load_frames += 1;
            assert_eq!(
                step.entered,
                (load_frames == 1).then_some(BattleEntered::Loading)
            );
            assert!(step.updated);
            assert!(stage.loading());
            assert!(stage.drawable());
            assert_eq!(stage.driver(Some(&session)), BattleDriver::Loading);

            let before = session_snapshot(&session);
            stage.draw(&mut surface).expect("load frame draws");
            stage.draw(&mut repeat).expect("repeated load frame draws");
            assert_eq!(surface.rgba(), repeat.rgba());
            assert_eq!(before, session_snapshot(&session));
            surface.layer().covered(FULL).expect("load covers 320x224");

            if load_frames == 1 {
                first_load_pixels = surface.rgba().to_vec();
            }
            settled_load_pixels = surface.rgba().to_vec();
        } else if saw_battle {
            if !handed_off {
                assert_eq!(
                    step.entered, None,
                    "encounter entry must hand off its loaded stage without rebuilding"
                );
                handed_off = true;
            }
            assert!(step.updated);
            assert!(!stage.loading());
            assert!(stage.active());
            assert!(stage.drawable());
            assert_eq!(stage.driver(Some(&session)), BattleDriver::Session);

            let before = session_snapshot(&session);
            stage.draw(&mut surface).expect("battle frame draws");
            stage
                .draw(&mut repeat)
                .expect("repeated battle frame draws");
            assert_eq!(surface.rgba(), repeat.rgba());
            assert_eq!(before, session_snapshot(&session));
            surface
                .layer()
                .covered(FULL)
                .expect("battle covers 320x224");

            if stage.view().is_some_and(|view| view.ready) {
                ready_pixels = surface.rgba().to_vec();
                // Skipped-draw control must produce identical pixels at the exact same tick.
                skip_stage.draw(&mut repeat).expect("skipped control draws");
                assert_eq!(ready_pixels, repeat.rgba());
                break;
            }
        }
    }

    assert!(
        load_frames >= 14,
        "expected full entry load sweep, got {load_frames}"
    );
    assert!(handed_off, "expected load-to-battle handoff");
    assert!(
        !ready_pixels.is_empty(),
        "expected command-ready battle screen"
    );
    // Negative controls: sweep fade progresses and command screen differs from loading.
    assert_ne!(first_load_pixels, settled_load_pixels);
    assert_ne!(settled_load_pixels, ready_pixels);

    // Escape via RUN (top menu cursor 2) until the battle closes cleanly.
    let mut closed = false;
    let mut press_toggle = false;
    for _ in 0..600 {
        let pad = if let Some(view) = stage.view() {
            if view.ready && view.cursor != 2 {
                press_toggle = !press_toggle;
                if press_toggle {
                    Pad::NEUTRAL.with(Button::Up)
                } else {
                    Pad::NEUTRAL
                }
            } else {
                press_toggle = !press_toggle;
                if press_toggle {
                    Pad::NEUTRAL.with(Button::Speak)
                } else {
                    Pad::NEUTRAL
                }
            }
        } else {
            Pad::NEUTRAL
        };
        let frame = session.frame(pad);
        let step = stage.observe_session(&assets, &session, frame.battle, frame.game_over);
        assert_eq!(step.fault, None);
        assert_eq!(step.error, None);
        assert!(!step.abort_battle);
        if step.closed {
            closed = true;
            break;
        }
    }
    assert!(closed, "sandbox battle should close after RUN");
    assert!(!stage.active());
    assert!(!stage.drawable());
    assert_eq!(stage.driver(Some(&session)), BattleDriver::Field);
    assert!(stage.draw(&mut surface).is_err());
    assert!(surface.rgba().iter().all(|&b| b == 0));

    // Restart on the SAME reused Stage via direct start (missing load phase)
    // with formation 1 (two enemies: Azure Jelly + Clock Mite).
    let direct = session.debug_battle(1);
    let step = stage.observe_battle_frame(&assets, &session, direct);
    assert_eq!(step.fault, None);
    assert_eq!(step.error, None);
    assert!(!step.abort_battle);
    assert!(!step.closed);
    assert_eq!(
        step.entered,
        Some(BattleEntered::Start(BattleStart::Encounter(1)))
    );
    assert!(step.updated);
    assert!(stage.active());
    assert!(!stage.loading());
    assert!(stage.drawable());
    assert_eq!(stage.enabled_bodies(), Some(2));
    assert_eq!(stage.driver(Some(&session)), BattleDriver::Session);

    stage
        .draw(&mut surface)
        .expect("restarted formation 1 draws");
    stage.draw(&mut repeat).expect("repeated formation 1 draws");
    assert_eq!(surface.rgba(), repeat.rgba());
    surface
        .layer()
        .covered(FULL)
        .expect("formation 1 covers 320x224");
    // Negative control: restarted two-enemy formation differs from formation 0.
    assert_ne!(surface.rgba(), ready_pixels.as_slice());

    // Explicit reset clears the active encounter while keeping reusable pack art.
    stage.reset();
    assert!(!stage.active());
    assert!(!stage.drawable());
    assert!(stage.draw(&mut surface).is_err());
    assert!(surface.rgba().iter().all(|&b| b == 0));

    // Restarting formation 0 directly after reset matches a fresh Stage byte-for-byte.
    session.abort_battle();
    let restart_frame = session.debug_battle(0);
    let mut fresh_stage = Stage::load(&overlay, session.runtime().dialogue_pack())
        .expect("fresh sandbox battle stage loads");
    let (_, mut fresh_session) = sandbox_session(true);
    let fresh_frame = fresh_session.debug_battle(0);

    let reused_step = stage.observe_battle_frame(&assets, &session, restart_frame);
    let fresh_step = fresh_stage.observe_battle_frame(&assets, &fresh_session, fresh_frame);
    assert_eq!(reused_step, fresh_step);
    stage
        .draw(&mut surface)
        .expect("reused stage draws after reset");
    fresh_stage.draw(&mut repeat).expect("fresh stage draws");
    assert_eq!(surface.rgba(), repeat.rgba());
}

#[test]
fn sandbox_session_missing_pack_and_unpresentable_start_abort_battle() {
    // 1. Session without battle pack: debug_battle returns a fault-only BattleFrame.
    let (assets, mut session) = sandbox_session(false);
    let mut stage = Stage::load(&assets, session.runtime().dialogue_pack())
        .expect("sandbox battle stage loads");
    let frame = session.debug_battle(0);
    let step = stage.observe_battle_frame(&assets, &session, frame);
    assert!(step.fault.is_some());
    assert!(!step.abort_battle);
    assert!(!step.updated);
    assert!(!stage.active());
    assert!(!stage.drawable());

    // 2. Session with battle pack enabled, but presenter has no battle art loaded:
    //    start fails and signals abort_battle so the host stops the unseen fight.
    let (assets, mut session) = sandbox_session(true);
    let mut unconfigured = Stage::default();
    let frame = session.debug_battle(0);
    assert!(session.battle_active());
    let step = unconfigured.observe_battle_frame(&assets, &session, frame);
    assert!(step.abort_battle);
    assert!(step.error.is_some());
    assert!(!step.updated);
    assert!(!unconfigured.active());
    assert!(!unconfigured.drawable());

    session.abort_battle();
    assert!(!session.battle_active());

    // 3. Negative control: strict PackOverlay still refuses sandbox's non-CRAM
    //    slime colour rather than weakening strict software certification.
    let (overlay, mut strict_session) = sandbox_session(true);
    let mut strict_stage = Stage::load(&overlay, strict_session.runtime().dialogue_pack())
        .expect("sandbox stage loads");
    let frame = strict_session.debug_battle(0);
    let step = strict_stage.observe_battle_frame(&overlay, &strict_session, frame);
    assert!(step.abort_battle);
    assert!(
        step.error
            .as_deref()
            .is_some_and(|e| e.contains("outside its declared CRAM palette"))
    );
    assert!(!strict_stage.active());
}
