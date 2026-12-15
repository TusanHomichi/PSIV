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
