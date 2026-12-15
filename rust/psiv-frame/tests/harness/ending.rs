use crate::{sandbox_host_at, selectors_from};
use psiv_frame::harness::EndingProbe;
use psiv_runtime::Pad;

#[test]
fn ending_captures_need_every_completed_tick_from_the_same_session() {
    let pack = psiv_testkit::sandbox_pack();
    let selectors = selectors_from(&[], &[]);
    let (a, mut first, mut presenter) = sandbox_host_at(&pack, &selectors, None);
    let (b, mut second, mut other) = sandbox_host_at(&pack, &selectors, None);
    let mut probe = EndingProbe::staff();
    assert_eq!(
        probe.labels(),
        ["before", "fall", "dark", "rise", "after", "cleared"]
    );
    assert!(probe.observe(&first, &presenter).is_err());
    presenter.step(&mut first, Pad::NEUTRAL, &a);
    assert!(probe.observe(&first, &presenter).unwrap().is_none());
    assert!(probe.observe(&first, &presenter).is_err());
    for _ in 0..2 {
        other.step(&mut second, Pad::NEUTRAL, &b);
    }
    assert!(probe.observe(&second, &other).is_err());
    assert!(EndingProbe::credits().observe(&second, &other).is_err());
    presenter.step(&mut first, Pad::NEUTRAL, &a);
    assert!(probe.observe(&first, &other).is_err());
    assert!(probe.observe(&first, &presenter).unwrap().is_none());
    for _ in 0..2 {
        presenter.step(&mut first, Pad::NEUTRAL, &a);
    }
    assert!(probe.observe(&first, &presenter).is_err());
    assert!(!probe.complete());
}

#[test]
fn ending_requires_an_observed_frame_after_reloading_the_pack() {
    let pack = psiv_testkit::sandbox_pack();
    let (assets, mut session, mut presenter) =
        sandbox_host_at(&pack, &selectors_from(&[], &[]), None);
    let mut probe = EndingProbe::staff();
    presenter.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(probe.observe(&session, &presenter).unwrap().is_none());
    let _dropped = presenter.begin_tick(None);
    let _unobserved = session.frame(Pad::NEUTRAL);
    presenter.reload_pack(
        &session,
        session.title().is_some(),
        &crate::PackOverlay::base(&pack),
        crate::Stage::default(),
    );
    assert_eq!(presenter.tick(), 2);
    assert!(presenter.is_synced_with(&session));
    assert!(probe.observe(&session, &presenter).is_err());
}

#[test]
fn ending_requires_an_emitted_frame_on_the_first_tick() {
    let pack = psiv_testkit::sandbox_pack();
    let (_, mut session, _) = sandbox_host_at(&pack, &selectors_from(&[], &[]), None);
    let _unobserved = session.frame(Pad::NEUTRAL);
    let mut presenter = crate::PresentationState::default();
    let _dropped = presenter.begin_tick(None);
    presenter.enter_field(&session);
    assert_eq!(presenter.tick(), 1);
    assert!(presenter.is_synced_with(&session));
    assert!(EndingProbe::staff().observe(&session, &presenter).is_err());
}

#[test]
fn ending_requires_the_original_presenter_even_for_adjacent_real_frames() {
    let pack = psiv_testkit::sandbox_pack();
    let selectors = selectors_from(&[], &[]);
    let (assets, mut session, mut presenter) = sandbox_host_at(&pack, &selectors, None);
    let mut probe = EndingProbe::credits();
    presenter.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(probe.observe(&session, &presenter).unwrap().is_none());
    let mut replacement = crate::PresentationState::default();
    let _first_tick = replacement.begin_tick(None);
    replacement.enter_field(&session);
    replacement.step(&mut session, Pad::NEUTRAL, &assets);
    assert_eq!(replacement.tick(), 2);
    assert!(replacement.is_synced_with(&session));
    assert!(probe.observe(&session, &replacement).is_err());
}
