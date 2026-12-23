use psiv_core::SceneOp;
use psiv_data::{GameData, PackOverlay};
use psiv_runtime::Session;

use super::PresentationState;
use crate::display::PresentationStyle;
use crate::scene::planes::PlaneStatus;
use crate::stage_plane::StagePlane;

#[test]
fn staff_text_uploads_only_when_its_own_palette_changes() {
    check_palette_dependency(true);
}

#[test]
fn masked_panel_uploads_only_when_its_own_palette_changes() {
    check_palette_dependency(false);
}

fn check_palette_dependency(staff: bool) {
    let pack = PackOverlay::base(psiv_testkit::sandbox_pack());
    let session = Session::start(GameData::load_overlay(&pack).unwrap())
        .field()
        .unwrap();
    let mut state = PresentationState::default();
    state.enter_field(&session);
    let mut plane = StagePlane::new();
    plane
        .configure(session.runtime().dialogue_pack(), &pack)
        .unwrap();
    if staff {
        // Ending staff, line 2. Simulate an unrelated water cycle on line 0.
        state.text_plane.draw(0xFFFF_8406, 0xC100, "A").unwrap();
        state.text_plane.consume(&SceneOp::DmaPlanes);
    } else {
        plane.register_panel(
            7,
            session.runtime().dialogue_pack().font.png.clone(),
            psiv_data::color::IndexLayout::Line(2),
        );
        state.panels.push(7);
        state.panels.dma();
    }
    let mut words = [0; 64];
    words[32..48].fill(0x0eee);
    let mut draw = |words, revision| {
        assert!(state.cram.update(true, &words, revision));
        let out = plane.sync_stage(
            &state,
            &session,
            PresentationStyle::Retail,
            &pack,
            &mut &pack,
        );
        assert_eq!(out.text_visible, staff, "{:?}", out.diagnostics);
        let PlaneStatus::Ready { surface, changed } = out.status else {
            panic!("expected a visible stage, got {:?}", out.diagnostics)
        };
        (changed, surface.rgba().to_vec(), out.backdrop_rgb)
    };
    let (fresh, before, dark) = draw(words, 1);
    assert!(fresh);
    words[0] = 0x000e;
    let (changed, cycled, red) = draw(words, 2);
    assert_ne!(red, dark, "the host still has to update the clear colour");
    assert_eq!(before, cycled);
    assert!(
        !changed,
        "unrelated CRAM line re-uploaded stationary pixels"
    );
    words[32..48].fill(0x00e0);
    let (changed, tinted, _) = draw(words, 3);
    assert!(changed);
    assert_ne!(before, tinted);
}

#[test]
fn unmapped_type_one_cell_warns_without_failing_the_host() {
    let pack = PackOverlay::base(psiv_testkit::sandbox_pack());
    let session = Session::start(GameData::load_overlay(&pack).unwrap())
        .field()
        .unwrap();
    let mut state = PresentationState::default();
    state.enter_field(&session);
    let mut effects = super::state::HostEffects::new(
        psiv_runtime::FrameMode::Field,
        false,
        super::state::CameraTarget::Field(0, 0),
    );
    state.apply_events(
        &session,
        &[psiv_runtime::RuntimeEvent::WarpUnmapped {
            cell: psiv_core::Cell::new(30, 19),
        }],
        &mut effects,
    );
    assert!(
        effects.errors.is_empty(),
        "unmapped type-1 cell must not latch a fatal host error: {:?}",
        effects.errors
    );
    assert_eq!(effects.warnings.len(), 1);
    assert!(effects.warnings[0].contains("type-1 cell"));
}
