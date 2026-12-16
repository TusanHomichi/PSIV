//! Exercise the native sample clock on each desktop target without opening
//! a device. Audio callbacks need not coincide with fixed gameplay updates.

use kit_bevy_host::DEFAULT_FIXED_HZ;
use psiv_sound::{DRIVER_TICK_HZ, SAMPLE_RATE, SoundMachine, SoundSequence, StereoFrame};

fn start_tone() -> SoundMachine {
    let mut machine = SoundMachine::with_register_trace();
    machine.load(SoundSequence::fixture_tone());
    machine.start();
    machine
}

#[test]
fn callback_boundaries_preserve_the_fixed_tick_stream_and_fm_writes() {
    assert_eq!(DEFAULT_FIXED_HZ, f64::from(DRIVER_TICK_HZ));
    assert_eq!(SAMPLE_RATE % DRIVER_TICK_HZ, 0);
    let per_tick = (SAMPLE_RATE / DRIVER_TICK_HZ) as usize;
    assert_eq!(per_tick, 735);
    let mut fixed = start_tone();
    let mut expected = Vec::new();
    for tick in 1..=12 {
        expected.extend(fixed.render_frames(per_tick));
        assert_eq!(fixed.tick_count(), tick);
    }
    assert!(
        expected
            .iter()
            .any(|f| f.left.abs() > 0.001 && f.right.abs() > 0.001)
    );
    let writes = fixed.take_register_log();
    assert!(!writes.is_empty());
    assert_eq!(fixed.last_error(), None);

    let mut device = start_tone();
    let mut actual = vec![StereoFrame::default(); expected.len()];
    let mut offset = 0;
    for size in [256, 512, 127, 1024].into_iter().cycle() {
        let end = (offset + size).min(actual.len());
        device.render_into(&mut actual[offset..end]);
        offset = end;
        assert_eq!(device.tick_count(), offset.div_ceil(per_tick) as u64);
        if offset == actual.len() {
            break;
        }
    }
    assert_eq!(device.last_error(), None);
    assert_eq!(device.take_register_log(), writes);
    for (sample, (a, b)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(a, b, "different stereo sample at frame {sample}");
    }
}
