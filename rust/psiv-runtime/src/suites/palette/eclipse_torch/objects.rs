//! Isolated object-pass proof for the nine `$338` Eclipse Torch spawns (#675, #698):
//! verifies pre-pass-1 invisibility, every mapping transition, exact 32/48/64
//! clearing passes, and that neither `WaitFrames` (`VIntOnly`) nor `Wait`
//! (`MapOnly`) advances them without a `Field_UpdateObjects` pass.
use super::*;
use psiv_core::{
    EclipseTorchObject, EclipseTorchSequence, EclipseTorchSpawn, SceneRunner, StepFrames,
};

type Snapshot = Vec<(EclipseTorchSpawn, Option<u8>, u8)>;

fn snapshot(rt: &Runtime) -> Snapshot {
    rt.eclipse_torch_objects()
        .map(|o| (o.spawn(), o.mapping(), o.duration()))
        .collect()
}

fn spawned_with_park(park_ops: &'static [SceneOp]) -> Runtime {
    let mut rt = runtime_at(
        0x001,
        (0xBA0, 0xD0),
        [Some(CharId(0)), Some(CharId(1)), None, None, None],
        &[Flag::event(0x9B)],
    );
    let mut ops: Vec<SceneOp> = psiv_core::SCENES
        .iter()
        .find(|s| s.name == "Event_EclipseTorchUsed")
        .unwrap()
        .ops
        .iter()
        .filter(|op| matches!(op, SceneOp::CreateEclipseTorch(_)))
        .cloned()
        .collect();
    assert_eq!(ops.len(), 9);
    ops.extend_from_slice(park_ops);
    let leaked: &'static [SceneOp] = Box::leak(ops.into_boxed_slice());
    rt.scene = Some(SceneRunner::new(leaked, Vec::new(), StepFrames::default()));
    rt.scene_warmup = false;
    let events = rt.tick(Input::Neutral);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::SceneFaulted { .. }))
    );
    assert_eq!(rt.eclipse_torch_objects().count(), 9);
    rt
}

fn spawned() -> Runtime {
    const VINT_PARK: &[SceneOp] = &[SceneOp::WaitFrames(1000), SceneOp::Return(1)];
    spawned_with_park(VINT_PARK)
}

fn trace(rt: &mut Runtime) -> Vec<Snapshot> {
    let mut result = vec![snapshot(rt)];
    for _ in 1..=65 {
        rt.tick_field_objects();
        result.push(snapshot(rt));
    }
    result
}

/// Expected values independent of the routine: all passes, not just endpoints.
fn valid_trace(trace: &[Snapshot]) -> bool {
    if trace.len() != 66 {
        return false;
    }
    let positions = [
        (0xBA0, 0xC0),
        (0xB80, 0xA0),
        (0xBA0, 0xA0),
        (0xBC0, 0xA0),
        (0xB60, 0x80),
        (0xB80, 0x80),
        (0xBA0, 0x80),
        (0xBC0, 0x80),
        (0xBE0, 0x80),
    ];
    trace.iter().enumerate().all(|(pass, rows)| {
        let expected: Vec<_> = positions
            .iter()
            .enumerate()
            .filter_map(|(slot, &(x, y))| {
                let (sequence, period) = match slot {
                    0 => (EclipseTorchSequence::Fast, 8),
                    1..=3 => (EclipseTorchSequence::Medium, 12),
                    _ => (EclipseTorchSequence::Slow, 16),
                };
                (pass < period * 4).then_some((
                    EclipseTorchSpawn {
                        slot,
                        x,
                        y,
                        sequence,
                    },
                    (pass > 0).then_some((pass / period) as u8),
                    (period - 1 - pass % period) as u8,
                ))
            })
            .collect();
        *rows == expected
    })
}

#[test]
fn eclipse_torch_runtime_object_api_all_nine_every_pass() {
    if !pack_present() {
        return;
    }
    let mut rt = spawned();
    assert!(valid_trace(&trace(&mut rt)));
}

#[test]
fn eclipse_torch_controls_reject_uniform_delays_and_early_or_late_clear() {
    if !pack_present() {
        return;
    }
    let mut rt = spawned();
    let correct = trace(&mut rt);
    assert!(valid_trace(&correct));
    let mut early = correct.clone();
    early[31].retain(|(spawn, _, _)| spawn.slot != 0);
    assert!(!valid_trace(&early), "one pass early");
    let mut late = correct.clone();
    late[32].insert(0, correct[31][0]);
    assert!(!valid_trace(&late), "one pass late");
    let mut rt = spawned();
    for object in rt.eclipse_torch.values_mut() {
        let mut spawn = object.spawn();
        spawn.sequence = EclipseTorchSequence::Fast;
        *object = EclipseTorchObject::new(spawn);
    }
    let mut uniform = trace(&mut rt);
    // Keep the correct sequence labels: reject the timing, not just metadata.
    for rows in &mut uniform {
        for (spawn, _, _) in rows {
            spawn.sequence = correct[0][spawn.slot].0.sequence;
        }
    }
    assert!(!valid_trace(&uniform));
}

#[test]
fn eclipse_torch_vint_frames_do_not_advance_and_control_detects_an_object_pass() {
    if !pack_present() {
        return;
    }
    let mut rt = spawned();
    for pass in 0..65 {
        let before = snapshot(&rt);
        let frames = rt.frames;
        let maps = rt.map_updates().calls;
        for _ in 0..3 {
            rt.tick(Input::Neutral);
        }
        assert_eq!(rt.frames, frames + 3);
        assert_eq!(rt.map_updates().calls, maps, "VInt only");
        assert_eq!(snapshot(&rt), before, "no object pass at {pass}");
        rt.tick_field_objects();
        if pass < 64 {
            assert_ne!(snapshot(&rt), before, "control: a pass changes state");
        }
    }
}

#[test]
fn eclipse_torch_map_only_wait_does_not_advance_without_object_pass() {
    if !pack_present() {
        return;
    }
    const MAP_PARK: &[SceneOp] = &[SceneOp::Wait(1000), SceneOp::Return(1)];
    let mut rt = spawned_with_park(MAP_PARK);
    for pass in 0..65 {
        let before = snapshot(&rt);
        let frames = rt.frames;
        let maps = rt.map_updates().calls;
        for _ in 0..3 {
            rt.tick(Input::Neutral);
        }
        assert_eq!(rt.frames, frames + 3);
        assert_eq!(rt.map_updates().calls, maps + 3, "MapOnly runs map updates");
        assert_eq!(
            snapshot(&rt),
            before,
            "MapOnly must not advance $338 objects without Field_UpdateObjects at {pass}"
        );
        rt.tick_field_objects();
        if pass < 64 {
            assert_ne!(snapshot(&rt), before, "control: a pass changes state");
        }
    }
}
