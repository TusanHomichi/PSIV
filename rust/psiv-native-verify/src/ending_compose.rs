//! Drive the Ending through the regular presentation observer. Compare the
//! staff window and the entire credits frame with the same pinned PNGs and
//! phase predicates as the two native drivers. This module is test-only.
//!
//! Set PSIV_REQUIRE_ORACLE=1 to require the retail pack and both capture sets.
//! PSIV_ENDING_STAFF_ORACLE_DIR and PSIV_ENDING_CREDITS_ORACLE_DIR override
//! discovery under PSIV_ORACLE_ROOT/build/ending-{staff,credits}/*/oracle.

use std::collections::BTreeMap;
use std::path::Path;

use crate::ending_shared::{Ending, Frame as OracleFrame};
use crate::{ending_credits::CREDITS, ending_staff::STAFF, sha256};
use psiv_compare::{Mismatch, Region, Rgb, first_mismatch, read_rgb, region_rmse};
use psiv_core::StepFrames;
use psiv_data::{GameData, PRESENTATION_FILE, PackOverlay};
use psiv_frame::presenter::PresentationState;
use psiv_frame::software::{RenderCaches, RenderOptions, Renderer, Unsupported};
use psiv_frame::{Frame, HEIGHT, Rect, WIDTH};
use psiv_runtime::{Pad, Session, scene_fixture};
use serde_json::json;

mod inputs;
use inputs::{
    CREDITS_ORACLE_ENV, STAFF_ORACLE_ENV, oracle_root, require_oracle, resolve_oracle_dir,
    resolve_runtime_pack,
};

const ENDING_EVENT: u16 = 0x8021;
const EVENT_TICK: u64 = 30;
const MAX_TICKS: u64 = 62_000;

struct Plan {
    region: Region,
    rect: Rect,
    control_label: &'static str,
    control_frame: u64,
    digests: BTreeMap<u64, &'static str>,
}

impl Plan {
    fn load<P: OracleFrame>(ending: &Ending<'static, P>) -> Self {
        let [x, y, width, height] = ending.region.map(|v| usize::try_from(v).unwrap());
        let [left, top, w, h] = ending.region.map(|v| i32::try_from(v).unwrap());
        Self {
            region: Region {
                x,
                y,
                width,
                height,
            },
            rect: Rect::new(left, top, w, h),
            control_label: ending.control_label,
            control_frame: ending.control_frame,
            digests: ending
                .pairs
                .iter()
                .map(|p| (p.frame(), p.digest()))
                .collect(),
        }
    }
}

struct Host {
    session: Session,
    state: PresentationState,
    caches: RenderCaches,
}

impl Host {
    fn new(data: &GameData, overlay: &PackOverlay) -> Self {
        let session = scene_fixture(data.clone(), ENDING_EVENT, StepFrames::default())
            .expect("$8021 ending fixture exists")
            .expect("$8021 ending fixture builds");
        let mut state = PresentationState::default();
        let errors = state.configure_manifest(overlay);
        assert!(
            errors.is_empty(),
            "unexpected presentation manifest errors: {errors:?}"
        );
        let setup = state.enter_field(&session);
        assert!(setup.errors.is_empty(), "field setup: {:?}", setup.errors);
        let caches = RenderCaches::load(data, overlay).expect("render caches load");
        Self {
            session,
            state,
            caches,
        }
    }

    fn step_tick(&mut self, tick: u64, overlay: &PackOverlay) {
        let token = self.state.begin_tick(Some(self.session.activity()));
        assert_eq!(token.tick(), tick, "tick counter drift");
        if tick == EVENT_TICK {
            assert!(
                self.session.debug_start_event(ENDING_EVENT),
                "debug_start_event({ENDING_EVENT:#06x}) refused"
            );
            let setup = self.state.start_debug_scene(&self.session, ENDING_EVENT);
            assert!(setup.errors.is_empty(), "scene setup: {:?}", setup.errors);
        }
        let frame = self.session.frame(Pad::NEUTRAL);
        let effects = self
            .state
            .observe_frame(token, &self.session, frame, overlay);
        assert!(
            effects.errors.is_empty(),
            "tick {tick}: {:?}",
            effects.errors
        );
        assert!(self.state.is_synced_with(&self.session), "lost tick {tick}");
        assert_eq!(self.state.tick(), tick);
    }

    fn compose_checked(
        &mut self,
        renderer: &Renderer,
        overlay: &PackOverlay,
        label: &str,
    ) -> Frame {
        let drawn = renderer
            .compose_frame(
                &self.state,
                &mut self.caches,
                &self.session,
                overlay,
                RenderOptions::default(),
            )
            .unwrap_or_else(|err| panic!("{label}: compose_frame failed: {err}"));
        let repeat = renderer
            .compose_frame(
                &self.state,
                &mut self.caches,
                &self.session,
                overlay,
                RenderOptions::default(),
            )
            .unwrap_or_else(|err| panic!("{label}: repeat compose_frame failed: {err}"));
        // Frame's Debug output contains the entire RGB and coverage buffers.
        assert!(
            repeat == drawn,
            "{label}: repeat draw must be bit-identical"
        );
        drawn
    }

    fn assert_skipped_draw(
        &mut self,
        renderer: &Renderer,
        overlay: &PackOverlay,
        expected: &Frame,
        label: &str,
    ) {
        let skipped = renderer
            .compose_frame(
                &self.state,
                &mut self.caches,
                &self.session,
                overlay,
                RenderOptions::default(),
            )
            .unwrap_or_else(|err| panic!("{label}: skipped-draw compose_frame failed: {err}"));
        assert!(
            &skipped == expected,
            "{label}: skipped-draw equivalence failed"
        );
    }

    fn assert_unobserved_refused(&mut self, renderer: &Renderer, overlay: &PackOverlay) {
        let _ = self.session.frame(Pad::NEUTRAL);
        let result = renderer.compose_frame(
            &self.state,
            &mut self.caches,
            &self.session,
            overlay,
            RenderOptions::default(),
        );
        assert!(
            matches!(result, Err(Unsupported::Stage(_))),
            "expected a stage refusal after an unobserved session step"
        );
    }
}

fn frame_rgb(frame: &Frame) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: frame.rgb().to_vec(),
    }
}

fn read_oracle_frame(plan: &Plan, oracle_dir: &Path, frame_number: u64) -> Rgb {
    let path = oracle_dir.join(format!("frame_{frame_number}.png"));
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|err| panic!("failed reading oracle {}: {err}", path.display()));
    // Validate the bytes actually decoded, even if the file changed during
    // the long simulation after the initial whole-set identity check.
    let digest = plan.digests[&frame_number];
    assert_eq!(
        sha256(&bytes),
        digest,
        "oracle identity changed at {}",
        path.display()
    );
    let rgb = read_rgb(&bytes)
        .unwrap_or_else(|err| panic!("failed decoding oracle {}: {err}", path.display()));
    assert_eq!((rgb.width, rgb.height), (WIDTH, HEIGHT));
    rgb
}

fn verify_against_oracle(
    kind: &str,
    label: &str,
    tick: u64,
    oracle_frame: u64,
    plan: &Plan,
    drawn: &Frame,
    oracle_dir: &Path,
) {
    let region = plan.region;
    let rect = plan.rect;
    let oracle = read_oracle_frame(plan, oracle_dir, oracle_frame);
    let software = frame_rgb(drawn);
    let mismatch = first_mismatch(&software, &oracle, region).expect("comparable");
    let rmse = region_rmse(&software, &oracle, region).expect("comparable");
    assert_eq!(
        mismatch, None,
        "{kind} {label} tick {tick} vs frame_{oracle_frame}.png over {rect}: rmse={rmse:.6}, first_mismatch={mismatch:?}"
    );
    assert_eq!(
        rmse, 0.0,
        "{kind} {label} tick {tick} vs frame_{oracle_frame}.png over {rect}: nonzero rmse={rmse:.6}"
    );

    // 1-bit pixel perturbation negative controls at top-left, center, and
    // bottom-right of `rect` exercise the full width and height of the comparison.
    let probes = [
        (rect.x, rect.y),
        (rect.x + rect.width / 2, rect.y + rect.height / 2),
        (rect.x + rect.width - 1, rect.y + rect.height - 1),
    ];
    for (px, py) in probes {
        let original = drawn.pixel(px as usize, py as usize).expect("probe pixel");
        let flipped = [original[0] ^ 1, original[1], original[2]];
        let mut perturbed = drawn.clone();
        perturbed.put(px, py, flipped);
        let perturbed_rgb = frame_rgb(&perturbed);
        assert_eq!(
            first_mismatch(&perturbed_rgb, &oracle, region).expect("comparable"),
            Some(Mismatch {
                x: px as usize,
                y: py as usize,
                left: flipped,
                right: original,
            }),
            "{kind} {label} perturbation control at ({px}, {py})"
        );
        assert!(
            region_rmse(&perturbed_rgb, &oracle, region).expect("comparable") > 0.0,
            "{kind} {label} perturbation control at ({px}, {py}) must produce rmse > 0"
        );
    }

    // For bounded rectangles (staff roll), also prove a perturbation outside
    // the rectangle is ignored so the comparison stays strictly on `region`.
    if region.x > 0 || region.y > 0 {
        let outside_x = 0usize;
        let outside_y = 0usize;
        let original = drawn.pixel(outside_x, outside_y).expect("outside pixel");
        let mut outside = drawn.clone();
        outside.put(0, 0, [original[0] ^ 1, original[1], original[2]]);
        let outside_rgb = frame_rgb(&outside);
        assert_eq!(
            first_mismatch(&outside_rgb, &oracle, region).expect("comparable"),
            None,
            "{kind} {label}: pixel outside {rect} must not affect bounded region comparison"
        );
        assert_eq!(region_rmse(&outside_rgb, &oracle, region).unwrap(), 0.0);
    }
}

fn verify_plan_negative_control(
    kind: &str,
    plan: &Plan,
    captured: &BTreeMap<String, Frame>,
    oracle_dir: &Path,
) {
    let drawn = captured.get(plan.control_label).unwrap_or_else(|| {
        panic!(
            "{kind}: missing negative-control capture {}",
            plan.control_label
        )
    });
    let oracle = read_oracle_frame(plan, oracle_dir, plan.control_frame);
    let software = frame_rgb(drawn);
    let mismatch = first_mismatch(&software, &oracle, plan.region).expect("comparable");
    let rmse = region_rmse(&software, &oracle, plan.region).expect("comparable");
    assert!(
        mismatch.is_some() && rmse.is_finite() && rmse > 0.0,
        "{kind} negative control ({} vs frame_{}.png over {}) was not rejected: rmse={rmse:.6}",
        plan.control_label,
        plan.control_frame,
        plan.rect
    );
    eprintln!(
        "{kind} negative control rejected: {} vs frame_{}.png rmse={rmse:.6}",
        plan.control_label, plan.control_frame
    );
}

fn region_pixels_equal(left: &Frame, right: &Frame, rect: Rect) -> bool {
    (rect.y..rect.y + rect.height).all(|y| {
        (rect.x..rect.x + rect.width)
            .all(|x| left.pixel(x as usize, y as usize) == right.pixel(x as usize, y as usize))
    })
}

fn credits_matches(
    credits: &psiv_runtime::EndingCreditsView,
    words: &[u16; 64],
    index: usize,
) -> bool {
    let row = json!({
        "stage":credits.stage, "text_counter":credits.text_counter,
        "fg_y":credits.fg_y_scroll, "bg_y":credits.bg_y_scroll,
        "column_scroll":credits.column_scroll,
        "word0":words[0], "word18":words[18], "word30":words[30],
        "word47":words[47], "word50":words[50]
    });
    (CREDITS.phase)(index, &row, &CREDITS.pairs[index]).is_ok()
}

#[test]
fn ending_staff_and_credits_compose_matches_pinned_oracles() {
    let require = require_oracle();
    let repo_root = psiv_testkit::repo_root();
    let root = oracle_root();
    let staff_dir = std::env::var_os(STAFF_ORACLE_ENV);
    let credits_dir = std::env::var_os(CREDITS_ORACLE_ENV);
    let staff_oracle = resolve_oracle_dir(
        "ending-staff",
        STAFF_ORACLE_ENV,
        staff_dir.as_deref(),
        &root,
        require,
    )
    .unwrap_or_else(|err| panic!("ending_compose: {err}"));
    let credits_oracle = resolve_oracle_dir(
        "ending-credits",
        CREDITS_ORACLE_ENV,
        credits_dir.as_deref(),
        &root,
        require,
    )
    .unwrap_or_else(|err| panic!("ending_compose: {err}"));

    let pack = resolve_runtime_pack(
        std::env::var_os("PSIV_RUNTIME_PACK").as_deref(),
        &repo_root,
        require,
        [staff_dir.as_deref(), credits_dir.as_deref()],
    )
    .unwrap_or_else(|err| panic!("ending_compose: {err}"));
    let Some(pack) = pack else {
        eprintln!(
            "ending_compose: skipped (local runtime pack with {PRESENTATION_FILE} unavailable)"
        );
        return;
    };

    if staff_oracle.is_none() && credits_oracle.is_none() {
        eprintln!(
            "ending_compose: skipped (ending-staff and ending-credits oracle directories unavailable; \
             set {STAFF_ORACLE_ENV} and {CREDITS_ORACLE_ENV} or PSIV_REQUIRE_ORACLE=1)"
        );
        return;
    }

    let staff_plan = Plan::load(&STAFF);
    let credits_plan = Plan::load(&CREDITS);
    let staff_pairs = STAFF.pairs;
    let credits_pairs = CREDITS.pairs;

    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).expect("retail pack loads");
    let renderer = Renderer::load(&data, &overlay).expect("software renderer loads");

    let mut host = Host::new(&data, &overlay);
    let mut skip = Host::new(&data, &overlay);

    let mut drew_before_staff = false;
    let mut drew_during_staff = false;
    let mut drew_during_credits = false;
    let mut staff_seen = false;
    let mut staff_visible_frames: u32 = 0;
    let mut staff_next: usize = 0;
    let mut staff_ticks = Vec::new();
    let mut staff_frames: BTreeMap<String, Frame> = BTreeMap::new();

    let mut credits_next: usize = 0;
    let mut credits_ticks = Vec::new();
    let mut credits_frames: BTreeMap<String, Frame> = BTreeMap::new();

    for tick in 1..=MAX_TICKS {
        host.step_tick(tick, &overlay);
        skip.step_tick(tick, &overlay);

        // Exercise three successful off-schedule draws. The second host
        // advances the same presentation ticks without those draws.
        if tick == EVENT_TICK - 1 {
            host.compose_checked(&renderer, &overlay, "before event");
            drew_before_staff = true;
        }

        assert_eq!(host.state.tick(), skip.state.tick());
        // Staff roll observations (`native_ending_staff.gd` contract).
        if staff_next < staff_pairs.len() {
            assert!(
                tick <= 45_000,
                "staff observations missed their native deadline"
            );
            let text_visible = host
                .state
                .text_plane()
                .has_visible_content(host.state.flight_caption());
            let word47 = u64::from(host.state.cram().words()[47]);
            let target = &staff_pairs[staff_next];
            let phase = || {
                (STAFF.phase)(
                    staff_next,
                    &json!({
                        "word47": word47, "visible": text_visible
                    }),
                    target,
                )
            };
            let matched = if text_visible {
                staff_seen = true;
                staff_visible_frames += 1;
                // native_ending_staff.gd waits for all four plane transfers.
                staff_visible_frames >= 4 && phase().is_ok()
            } else if staff_seen && staff_next + 1 == staff_pairs.len() {
                phase().unwrap_or_else(|err| panic!("staff clear at tick {tick}: {err}"));
                true
            } else {
                false
            };

            if matched {
                assert!(
                    staff_ticks.last().is_none_or(|&prev| tick > prev),
                    "staff ticks must be strictly increasing"
                );
                assert!(drew_before_staff);
                if staff_next != 0 {
                    assert!(drew_during_staff);
                }
                let label = target.label();
                let drawn = host.compose_checked(&renderer, &overlay, label);
                skip.assert_skipped_draw(&renderer, &overlay, &drawn, label);
                drawn
                    .covered(staff_plan.rect)
                    .unwrap_or_else(|err| panic!("staff {label} ({}): {err}", staff_plan.rect));
                if let Some(dir) = staff_oracle.as_deref() {
                    verify_against_oracle(
                        "staff",
                        label,
                        tick,
                        target.frame(),
                        &staff_plan,
                        &drawn,
                        dir,
                    );
                }
                eprintln!(
                    "staff {label} observed tick {tick} frame {} over {} (word47={word47:#05x}, visible={text_visible})",
                    target.frame(),
                    staff_plan.rect
                );
                staff_ticks.push(tick);
                staff_frames.insert(label.to_owned(), drawn);
                staff_next += 1;
            } else if staff_next == 1 && !drew_during_staff {
                host.compose_checked(&renderer, &overlay, "between staff samples");
                drew_during_staff = true;
            }
        }

        // Credits observations (`native_ending_credits.gd` contract).
        if credits_next < credits_pairs.len()
            && let Some((stage, text_counter, fg_y, bg_y)) = host
                .session
                .runtime()
                .ending_credits()
                .filter(|credits| credits_matches(credits, host.state.cram().words(), credits_next))
                .map(|credits| {
                    (
                        credits.stage,
                        credits.text_counter,
                        credits.fg_y_scroll,
                        credits.bg_y_scroll,
                    )
                })
        {
            if credits_next != 0 {
                assert!(drew_during_credits);
            }
            let target = &credits_pairs[credits_next];
            assert!(
                credits_ticks.last().is_none_or(|&prev| tick > prev),
                "credits ticks must be strictly increasing"
            );
            let label = target.label();
            let drawn = host.compose_checked(&renderer, &overlay, label);
            skip.assert_skipped_draw(&renderer, &overlay, &drawn, label);
            drawn
                .covered(credits_plan.rect)
                .unwrap_or_else(|err| panic!("credits {label} ({}): {err}", credits_plan.rect));
            assert!(
                host.caches.residency().credits_active && host.caches.residency().credits_bytes > 0,
                "credits {label}: credits compositor must be resident"
            );
            if label == "tone_white" {
                assert!(
                    host.state.cram().live()
                        && host.state.cram().words().iter().all(|&w| w == 0x0EEE),
                    "credits tone_white must come from live 0x0EEE CRAM"
                );
                assert!(
                    host.state.display().transition().is_none(),
                    "credits tone_white must not come from a stuck transition cover"
                );
            }
            if let Some(dir) = credits_oracle.as_deref() {
                verify_against_oracle(
                    "credits",
                    label,
                    tick,
                    target.frame(),
                    &credits_plan,
                    &drawn,
                    dir,
                );
            }
            eprintln!(
                "credits {label} observed tick {tick} frame {} over {} (stage={stage}, tc={text_counter:#06x}, fg_y={fg_y:#06x}, bg_y={bg_y:#06x})",
                target.frame(),
                credits_plan.rect
            );
            credits_ticks.push(tick);
            credits_frames.insert(label.to_owned(), drawn);
            credits_next += 1;
        } else if credits_next == 1 && !drew_during_credits {
            host.compose_checked(&renderer, &overlay, "between credits samples");
            drew_during_credits = true;
        }

        if staff_next == staff_pairs.len() && credits_next == credits_pairs.len() {
            break;
        }
    }

    assert_eq!(
        staff_next,
        staff_pairs.len(),
        "did not observe all 6 staff roll phases (observed {staff_next})"
    );
    assert_eq!(
        credits_next,
        credits_pairs.len(),
        "did not observe all 8 credits phases (observed {credits_next})"
    );
    assert!(
        credits_ticks[0] > *staff_ticks.last().unwrap(),
        "credits must follow staff roll completion"
    );

    // Genuine pixel progression controls across staff fade and all credits stages.
    let before = &staff_frames["before"];
    let fall = &staff_frames["fall"];
    let dark = &staff_frames["dark"];
    let rise = &staff_frames["rise"];
    let after = &staff_frames["after"];
    assert!(!region_pixels_equal(before, fall, staff_plan.rect));
    assert!(!region_pixels_equal(fall, dark, staff_plan.rect));
    assert!(!region_pixels_equal(dark, rise, staff_plan.rect));
    assert!(!region_pixels_equal(rise, after, staff_plan.rect));
    assert!(region_pixels_equal(before, after, staff_plan.rect));

    for pair in credits_pairs.windows(2) {
        let a = &credits_frames[pair[0].label()];
        let b = &credits_frames[pair[1].label()];
        assert!(
            a != b,
            "credits phases {} and {} must differ",
            pair[0].label(),
            pair[1].label()
        );
    }

    // Plan-defined cross-phase negative controls.
    if let Some(dir) = staff_oracle.as_deref() {
        verify_plan_negative_control("staff", &staff_plan, &staff_frames, dir);
    }
    if let Some(dir) = credits_oracle.as_deref() {
        verify_plan_negative_control("credits", &credits_plan, &credits_frames, dir);
    }

    host.assert_unobserved_refused(&renderer, &overlay);

    eprintln!(
        "ending_compose summary: staff={}/6 (oracle={}), credits={}/8 (oracle={})",
        staff_frames.len(),
        staff_oracle.is_some(),
        credits_frames.len(),
        credits_oracle.is_some()
    );
}
