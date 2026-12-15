use super::*;

#[test]
fn out_of_range_viewport_error_does_not_block_recovery_to_prior_viewport() {
    let mut plane = FieldPlane::default();
    let valid_vp = FieldViewport::native((0, 0));
    plane.last_attempted_viewport = Some(valid_vp);

    assert!(plane.set_error_state(None, "field viewport dimensions out of range".to_owned()));
    assert_eq!(plane.last_attempted_viewport, None);
    assert!(plane.should_skip_retry(None));
    assert!(
        !plane.should_skip_retry(Some(valid_vp)),
        "switching back to a previously valid viewport must trigger a fresh render"
    );
}
