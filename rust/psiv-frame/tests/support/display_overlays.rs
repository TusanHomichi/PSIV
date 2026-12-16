//! Assert both colours and the order in which the hosts receive them.
use psiv_frame::display::{DisplayOverlays, PresentationStyle, poison_flash_color};
use psiv_frame::presenter::PresentationState;
use psiv_runtime::{RuntimeEvent, Session};

const STYLES: [PresentationStyle; 2] =
    [PresentationStyle::Retail, PresentationStyle::ReduceFlashes];

pub(crate) fn assert_display_overlays(
    presenter: &PresentationState,
    session: &Session,
    expect_poison: bool,
    expect_display_off: Option<[u8; 3]>,
    label: &str,
) {
    let expected_off_layer = expect_display_off.map(|rgb| {
        let [r, g, b] = rgb.map(|channel| f32::from(channel) / 255.0);
        [r, g, b, 1.0]
    });
    for style in STYLES {
        let expected_poison = expect_poison.then(|| poison_flash_color(style));
        let overlays = presenter.display_overlays(session, style);
        assert_eq!(
            overlays,
            DisplayOverlays {
                poison_flash: expected_poison,
                display_off: expect_display_off,
            },
            "{label} ({style:?})"
        );
        assert_eq!(
            overlays.layers(),
            [
                (DisplayOverlays::POISON_Z, expected_poison),
                (DisplayOverlays::DISPLAY_OFF_Z, expected_off_layer),
            ],
            "{label} ({style:?}) layers"
        );
    }
}

pub(crate) fn assert_overlays_suppressed(
    presenter: &PresentationState,
    session: &Session,
    label: &str,
) {
    assert_display_overlays(presenter, session, false, None, label);
}

pub(crate) fn trigger_poison_flash(presenter: &mut PresentationState, session: &Session) {
    let flash = presenter.observe_events(session, &[RuntimeEvent::FieldPoisonFlash]);
    assert!(flash.errors.is_empty() && flash.poison_flashed);
    assert!(presenter.display().poison_flash());
}
