//! Reusable whole-frame oracle verification support for
//! [`psiv_frame::software::Renderer::compose_frame`] over
//! [`psiv_frame::presenter::PresentationState`] and [`RenderCaches`] (#886).
//!
//! Shared by all 62 certification pairs, including the 17 battle fixtures.
//!
//! Local ROM-derived packs (`PSIV_RUNTIME_PACK`) and pinned oracle frames
//! (`PSIV_ORACLE_ROOT`) are optional by default so source-only checkouts and
//! hosted CI skip only absent local inputs while reporting exact counts and
//! unavailable paths. Set `PSIV_REQUIRE_ORACLE=1` to fail instead of skipping
//! when any pack or pinned oracle capture is missing.

#[path = "pin.rs"]
mod pin;

use std::path::PathBuf;

use psiv_compare::{Mismatch, Region, Rgb, first_mismatch, read_rgb, region_rmse};
use psiv_data::{GameData, PackOverlay};
use psiv_frame::battle::stage::Stage;
use psiv_frame::presenter::{HostEffects, PresentationState};
use psiv_frame::software::{RenderCaches, RenderOptions, Renderer, Unsupported};
use psiv_frame::{Frame, HEIGHT, Rect, WIDTH};
use psiv_runtime::{Pad, Session};

pub const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

/// One certified `psiv-native-verify certify` pair pinned for whole-frame software
/// verification.
///
/// `sha` pins the encoded PNG bytes; `rgb_sha` pins the decoded 320×224 RGB24
/// `kit_oracle::FrameReceipt` digest when previously recorded for this pair.
#[derive(Debug, Clone, Copy)]
pub struct PairPin {
    pub name: &'static str,
    /// Native screenshot request tick. The viewport still shows tick `tick - 1`.
    pub tick: u32,
    pub frame: u64,
    pub path: &'static str,
    pub sha: &'static str,
    pub rgb_sha: Option<&'static str>,
    pub rect: Rect,
}

/// Outcome of verifying one composed [`Frame`] against a [`PairPin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairOutcome {
    /// Verified against both the pinned PNG SHA-256 and decoded RGB24 receipt.
    MatchedPngAndRgb,
    /// Verified against the pinned PNG SHA-256 (no RGB24 receipt pin recorded).
    MatchedPngOnly,
    /// Local oracle PNG was absent; only software coverage and invariants ran.
    UnavailableOracle,
}

/// Per-suite verification accounting so skipped local inputs are always
/// reported explicitly with counts and missing paths rather than hidden behind
/// a silent pass.
#[derive(Debug, Clone)]
pub struct VerifyReport {
    pub suite: &'static str,
    pub checked: usize,
    pub matched_png_and_rgb: usize,
    pub matched_png_only: usize,
    pub unavailable: Vec<(&'static str, &'static str)>,
}

impl VerifyReport {
    #[must_use]
    pub fn new(suite: &'static str) -> Self {
        Self {
            suite,
            checked: 0,
            matched_png_and_rgb: 0,
            matched_png_only: 0,
            unavailable: Vec::new(),
        }
    }

    pub fn record(&mut self, pair: &PairPin, outcome: PairOutcome) {
        self.checked += 1;
        match outcome {
            PairOutcome::MatchedPngAndRgb => self.matched_png_and_rgb += 1,
            PairOutcome::MatchedPngOnly => self.matched_png_only += 1,
            PairOutcome::UnavailableOracle => self.unavailable.push((pair.name, pair.path)),
        }
    }

    pub fn merge(&mut self, other: Self) {
        self.checked += other.checked;
        self.matched_png_and_rgb += other.matched_png_and_rgb;
        self.matched_png_only += other.matched_png_only;
        self.unavailable.extend(other.unavailable);
    }

    #[must_use]
    pub fn compared(&self) -> usize {
        self.matched_png_and_rgb + self.matched_png_only
    }

    /// Asserts that every expected pair was observed and prints exact oracle
    /// comparison counts and any unavailable paths.
    pub fn finish(&self, expected_total: usize) {
        assert_eq!(
            self.checked, expected_total,
            "{}: expected {expected_total} pairs, observed {}",
            self.suite, self.checked
        );
        if self.unavailable.is_empty() {
            eprintln!(
                "{}: verified {}/{} oracle pairs (png+rgb={}, png-only={}, unavailable=0)",
                self.suite,
                self.compared(),
                expected_total,
                self.matched_png_and_rgb,
                self.matched_png_only
            );
        } else {
            let missing: Vec<String> = self
                .unavailable
                .iter()
                .map(|(name, path)| format!("{name}={path}"))
                .collect();
            eprintln!(
                "{}: verified {}/{} oracle pairs (png+rgb={}, png-only={}, unavailable={}: {})",
                self.suite,
                self.compared(),
                expected_total,
                self.matched_png_and_rgb,
                self.matched_png_only,
                self.unavailable.len(),
                missing.join(", ")
            );
        }
    }
}

/// Live [`Session`] paired with its observed [`PresentationState`] and reusable
/// [`RenderCaches`] for deterministic, repeatable, skippable whole-frame draws.
pub struct ComposeHost {
    pub session: Session,
    pub state: PresentationState,
    pub caches: RenderCaches,
    first_draw_tick: Option<u64>,
}

impl ComposeHost {
    /// Initializes presentation state from `session`, `data` and `overlay`,
    /// loading `presentation/panels.json`, optionally mounting the shared
    /// battle [`Stage`], calling `enter_field`, and loading [`RenderCaches`].
    pub fn new(session: Session, data: &GameData, overlay: &PackOverlay, load_stage: bool) -> Self {
        let mut state = PresentationState::default();
        let manifest_errors = state.configure_manifest(overlay);
        assert!(
            manifest_errors.is_empty(),
            "unexpected presentation manifest errors: {manifest_errors:?}"
        );
        if load_stage {
            let stage = Stage::load(overlay, session.runtime().dialogue_pack())
                .expect("battle stage loads from retail pack");
            state.set_stage(stage);
        }
        let _ = state.enter_field(&session);
        let caches = RenderCaches::load(data, overlay).unwrap();
        Self {
            session,
            state,
            caches,
            first_draw_tick: None,
        }
    }

    /// Advances one observed tick through [`PresentationState::step`].
    pub fn step(&mut self, pad: Pad, overlay: &PackOverlay) -> HostEffects {
        self.state.step(&mut self.session, pad, overlay)
    }

    /// The camp debug hook runs between begin_tick and the shell's one neutral
    /// frame. Any navigation in the hook spends session frames only.
    pub fn step_debug_camp(&mut self, overlay: &PackOverlay, navigate: impl FnOnce(&mut Session)) {
        let token = self.state.begin_tick(Some(self.session.activity()));
        if token.tick() == u64::from(crate::camp_root_fixture::CAMP_TICK) {
            assert!(self.session.open_camp_menu(), "debug camp opens");
            navigate(&mut self.session);
        }
        let frame = self.session.frame(Pad::NEUTRAL);
        let _ = self
            .state
            .observe_frame(token, &self.session, frame, overlay);
    }

    pub fn compose_once(
        &mut self,
        renderer: &Renderer,
        overlay: &PackOverlay,
        options: RenderOptions,
        label: &str,
    ) -> Frame {
        let tick = self.state.tick();
        let drawn = renderer
            .compose_frame(
                &self.state,
                &mut self.caches,
                &self.session,
                overlay,
                options,
            )
            .unwrap_or_else(|err| panic!("{label} compose_frame failed at tick {tick}: {err}"));
        self.first_draw_tick.get_or_insert(tick);
        drawn
    }

    /// Composes one frame through [`Renderer::compose_frame`] and asserts that
    /// a repeated draw without advancing state yields bit-identical pixels.
    pub fn compose_checked(
        &mut self,
        renderer: &Renderer,
        overlay: &PackOverlay,
        options: RenderOptions,
        label: &str,
    ) -> Frame {
        let drawn = self.compose_once(renderer, overlay, options, label);
        let repeat = self.compose_once(renderer, overlay, options, label);
        assert_eq!(repeat, drawn, "{label} repeat draw");
        drawn
    }

    /// The primary host must have successfully composed an earlier tick that
    /// the second host skipped. Repeating the target alone cannot prove this.
    pub fn compose_with_skip(
        &mut self,
        skip: &mut Self,
        renderer: &Renderer,
        overlay: &PackOverlay,
        options: RenderOptions,
        label: &str,
    ) -> Frame {
        assert_eq!(self.state.tick(), skip.state.tick(), "{label} host ticks");
        let drawn = self.compose_checked(renderer, overlay, options, label);
        let skipped = skip.compose_once(renderer, overlay, options, label);
        assert!(
            self.first_draw_tick.unwrap() < skip.first_draw_tick.unwrap(),
            "{label} needs a successful primary draw before the first skipped-host draw"
        );
        assert_eq!(skipped, drawn, "{label} skipped-draw equivalence");
        drawn
    }

    /// Godot reads back the previous viewport during the shot's physics tick.
    pub fn compose_shot(
        &mut self,
        skip: &mut Self,
        renderer: &Renderer,
        overlay: &PackOverlay,
        options: RenderOptions,
        pair: &PairPin,
    ) -> Frame {
        assert_eq!(
            self.state.tick() + 1,
            u64::from(pair.tick),
            "{} must use the previous render",
            pair.name
        );
        self.compose_with_skip(skip, renderer, overlay, options, pair.name)
    }

    /// Negative control: advancing `session` without observing through
    /// [`PresentationState`] must refuse `compose_frame` with
    /// `Unsupported::Stage`.
    pub fn assert_unobserved_refused(
        &mut self,
        renderer: &Renderer,
        overlay: &PackOverlay,
        options: RenderOptions,
        label: &str,
    ) {
        let _ = self.session.frame(Pad::NEUTRAL);
        let result = renderer.compose_frame(
            &self.state,
            &mut self.caches,
            &self.session,
            overlay,
            options,
        );
        assert!(
            matches!(result, Err(Unsupported::Stage(_))),
            "{label}: expected Err(Unsupported::Stage(_)) after unobserved step, got {result:?}"
        );
    }
}

/// Returns `true` when `PSIV_REQUIRE_ORACLE` opts into failing instead of
/// skipping absent local pack/oracle inputs.
#[must_use]
pub fn require_oracle() -> bool {
    std::env::var("PSIV_REQUIRE_ORACLE")
        .ok()
        .is_some_and(|raw| {
            matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
}

/// Resolves the local retail pack (`PSIV_RUNTIME_PACK` or `runtime-pack/`),
/// printing a clear diagnostic when absent or panicking under
/// `PSIV_REQUIRE_ORACLE=1`.
pub fn load_retail_pack(marker: &str, suite: &str) -> Option<PathBuf> {
    if let Some(pack) = psiv_testkit::runtime_pack(marker) {
        return Some(pack);
    }
    if require_oracle() {
        panic!(
            "{suite}: local runtime pack ({marker}) unavailable while PSIV_REQUIRE_ORACLE is set"
        );
    }
    eprintln!("{suite}: skipped (local runtime pack with {marker} unavailable)");
    None
}

#[must_use]
pub fn frame_rgb(frame: &Frame) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: frame.rgb().to_vec(),
    }
}

#[must_use]
pub fn region(rect: Rect) -> Region {
    let at = |value: i32| usize::try_from(value).expect("region inside frame");
    Region {
        x: at(rect.x),
        y: at(rect.y),
        width: at(rect.width),
        height: at(rect.height),
    }
}

/// Verifies one composed [`Frame`] against `pair`:
/// - Always checks strict coverage over `pair.rect`.
/// - When the local oracle PNG is present, verifies its PNG SHA-256 and, when
///   `pair.rgb_sha` is `Some`, verifies its decoded RGB24 `FrameReceipt`.
/// - Requires `first_mismatch == None` and `region_rmse == 0.0` over `pair.rect`
///   (and `software.verify_frame` when `pair.rect == FULL` and `rgb_sha` is set).
/// - Runs 1-bit pixel perturbation negative controls at the top-left corner,
///   center, and bottom-right corner of `pair.rect` so a 1-row/1-column crop
///   cannot pass undetected.
pub fn verify_pair(pair: &PairPin, drawn: &Frame) -> PairOutcome {
    drawn
        .covered(pair.rect)
        .unwrap_or_else(|err| panic!("{} ({}): {err}", pair.name, pair.rect));
    let Some(bytes) = pin::pinned(pair.path, pair.sha) else {
        if require_oracle() {
            panic!(
                "{} ({}) unavailable while PSIV_REQUIRE_ORACLE is set",
                pair.name, pair.path
            );
        }
        return PairOutcome::UnavailableOracle;
    };

    let (oracle, receipt, outcome) = match pair.rgb_sha {
        Some(rgb_sha) => {
            let (oracle, receipt) = pin::verified(&bytes, pair.frame, rgb_sha);
            (oracle, Some(receipt), PairOutcome::MatchedPngAndRgb)
        }
        None => {
            let oracle = read_rgb(&bytes).expect("pinned oracle PNG decodes");
            (oracle, None, PairOutcome::MatchedPngOnly)
        }
    };

    let area = region(pair.rect);
    let software = frame_rgb(drawn);
    let mismatch = first_mismatch(&software, &oracle, area).expect("comparable");
    let error = region_rmse(&software, &oracle, area).expect("comparable");
    assert_eq!(
        mismatch, None,
        "{} tick {} frame {} ({}): rmse={error:.6}",
        pair.name, pair.tick, pair.frame, pair.rect
    );
    assert_eq!(
        error, 0.0,
        "{} tick {} frame {}",
        pair.name, pair.tick, pair.frame
    );
    if pair.rect == FULL
        && let Some(pin_receipt) = receipt.as_ref()
    {
        software
            .verify_frame(pair.frame, pin_receipt)
            .unwrap_or_else(|err| {
                panic!(
                    "{} tick {} frame {} RGB24 receipt mismatch: {err}",
                    pair.name, pair.tick, pair.frame
                )
            });
    }

    // Negative controls: 1-bit perturbations at top-left, center, and
    // bottom-right of `pair.rect` must be located at each exact pixel with
    // `rmse > 0` (proving no silent edge cropping).
    let probes = [
        (pair.rect.x, pair.rect.y),
        (
            pair.rect.x + pair.rect.width / 2,
            pair.rect.y + pair.rect.height / 2,
        ),
        (
            pair.rect.x + pair.rect.width - 1,
            pair.rect.y + pair.rect.height - 1,
        ),
    ];
    for (px, py) in probes {
        let original = drawn.pixel(px as usize, py as usize).expect("probe pixel");
        let flipped = [original[0] ^ 1, original[1], original[2]];
        let mut perturbed = drawn.clone();
        perturbed.put(px, py, flipped);
        let perturbed_rgb = frame_rgb(&perturbed);
        assert_eq!(
            first_mismatch(&perturbed_rgb, &oracle, area).expect("comparable"),
            Some(Mismatch {
                x: px as usize,
                y: py as usize,
                left: flipped,
                right: original,
            }),
            "{} perturbation control at ({px}, {py})",
            pair.name
        );
        assert!(region_rmse(&perturbed_rgb, &oracle, area).expect("comparable") > 0.0);
        if pair.rect == FULL
            && let Some(pin_receipt) = receipt.as_ref()
        {
            assert!(
                perturbed_rgb.verify_frame(pair.frame, pin_receipt).is_err(),
                "{} RGB24 receipt must reject perturbation at ({px}, {py})",
                pair.name
            );
        }
    }

    let pin_kind = match outcome {
        PairOutcome::MatchedPngAndRgb => "png+rgb",
        PairOutcome::MatchedPngOnly => "png-only",
        PairOutcome::UnavailableOracle => unreachable!(),
    };
    eprintln!(
        "{} matched tick {} frame {} over {} ({pin_kind})",
        pair.name, pair.tick, pair.frame, pair.rect
    );
    outcome
}
