//! Exercise the ordinary host pad and both branches of a live choice.
//! All selectors and schedule entries are in memory.
use super::*;
use crate::{compile_scenes, with_stage};
use psiv_frame::harness::HarnessStepper;
use psiv_runtime::Button;

type Environment = BTreeMap<&'static str, OsString>;

fn house(answer: &str) -> Environment {
    Environment::from([
        ("PSIV_LOAD_SLOT", "1".into()),
        ("PSIV_DEBUG_SHOT_SCHEDULE", "/virtual/house.json".into()),
        ("PSIV_DEBUG_EVENT", "3B".into()),
        ("PSIV_DEBUG_RETAIL_PACE", "1".into()),
        ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1".into()),
        ("PSIV_DEBUG_HOUSE_ANSWER", answer.into()),
    ])
}

fn select(env: &Environment, args: &[&str]) -> LaunchSelectors {
    LaunchSelectors::from_lookup(|k| env.get(k).cloned(), args.iter().map(OsString::from))
}

#[test]
fn the_host_delivers_one_tick_per_press_before_the_corresponding_draw() {
    for (answer, presses) in [
        ("yes", vec![(499, Button::Speak)]),
        ("no", vec![(449, Button::Down), (499, Button::Speak)]),
        ("cancel", vec![(499, Button::Cancel)]),
    ] {
        let probe = select(&house(answer), &[]).input_probe().unwrap().unwrap();
        let held: Vec<_> = (0..=623)
            .filter_map(|t| probe.button_at(t).map(|b| (t, b)))
            .collect();
        let edges: Vec<_> = (0..=623)
            .filter_map(|t| probe.edge_at(t).map(|edge| (t, edge)))
            .collect();
        assert_eq!(held, presses);
        assert_eq!(
            edges,
            presses
                .into_iter()
                .flat_map(|(t, b)| [(t, (b, true)), (t + 1, (b, false))])
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn house_answers_require_one_slot_one_event_and_retail_pacing() {
    let base = house("yes");
    for slot in ["1", "2", "3"] {
        for event in ["3B", "0x3B"] {
            let mut env = base.clone();
            env.insert("PSIV_LOAD_SLOT", slot.into());
            env.insert("PSIV_DEBUG_EVENT", event.into());
            for key in [DebugVar::Route, DebugVar::SceneTicks, DebugVar::Input] {
                env.insert(key.name(), "1".into());
            }
            assert_eq!(
                select(&env, &["--trace"]).input_probe(),
                Ok(Some(InputProbe::HouseYes))
            );
        }
    }
    for (key, values) in [
        (DebugVar::LoadSlot, &["", "0", "4", " 1 ", "one"][..]),
        (DebugVar::ShotSchedule, &[""]),
        (
            DebugVar::Event,
            &["", "3A", "0x3C", "59", "0x3B0", "not_hex"],
        ),
        (DebugVar::RetailPace, &["", "0", "true", "2"]),
        (DebugVar::AutocloseScene, &["", "0", "true", "2"]),
        (
            DebugVar::HouseAnswer,
            &["", "up", "1", "YES", "no ", " cancel"],
        ),
    ] {
        let mut env = base.clone();
        env.remove(key.name());
        if key == DebugVar::HouseAnswer {
            assert_eq!(select(&env, &[]).input_probe(), Ok(None));
        } else {
            assert!(select(&env, &[]).input_probe().is_err(), "missing {key:?}");
        }
        for &value in values {
            env.insert(key.name(), value.into());
            assert!(select(&env, &[]).input_probe().is_err(), "{key:?}={value}");
        }
    }
    for var in DebugVar::ALL {
        if base.contains_key(var.name())
            || matches!(
                var,
                DebugVar::Route | DebugVar::Input | DebugVar::SceneTicks
            )
        {
            continue;
        }
        for value in ["", "0", "1", "up", "30", "35"] {
            let mut env = base.clone();
            env.insert(var.name(), value.into());
            let probe = select(&env, &[]).input_probe();
            if var == DebugVar::NativeTape && value == "1" {
                assert_eq!(probe, Ok(None));
            } else {
                assert!(probe.is_err(), "accepted {var:?}={value}");
            }
        }
    }
    for arg in [
        "--psiv-load-slot=2",
        "--psiv-load-slot=9",
        "--psiv-debug-battle=0x88",
    ] {
        assert!(select(&base, &[arg]).input_probe().is_err(), "{arg}");
    }
    for env in [&base, &house("invalid")] {
        assert!(matches!(
            boot_session(sandbox_data(), &select(env, &[]), &BootOptions::default()),
            Err(BootError::InputProbe(_))
        ));
    }
}

#[cfg(unix)]
#[test]
fn only_the_schedule_path_may_contain_non_unicode_bytes() {
    for key in house("yes").keys() {
        let mut env = house("yes");
        env.insert(key, non_unicode(&[b'/', b'x', 0xff]));
        let result = select(&env, &[]).input_probe();
        if *key == DebugVar::ShotSchedule.name() {
            assert_eq!(result, Ok(Some(InputProbe::HouseYes)));
        } else {
            assert!(result.is_err(), "{key}");
        }
        env.insert("PSIV_NATIVE_TAPE", "1".into());
        assert_eq!(select(&env, &[]).input_probe(), Ok(None));
    }
}

#[test]
fn a_complete_schedule_pairs_the_prompt_cursor_and_answer_with_state() {
    let sel = select(&house("yes"), &[]);
    let entries: Vec<_> = [400, 480, 620]
        .map(|tick| ShotScheduleEntry {
            tick,
            shot: format!("{tick}.png"),
            state: Some(format!("{tick}.json")),
        })
        .to_vec();
    let valid = |list| {
        ShotSchedule::Entries(list)
            .check_input_schedule(&sel)
            .is_ok()
    };
    assert!(valid(entries.clone()));
    assert!(ShotSchedule::Unset.check_input_schedule(&sel).is_err());
    for i in 0..3 {
        let mut missing = entries.clone();
        missing.remove(i);
        assert!(!valid(missing));
        let mut shifted = entries.clone();
        shifted[i].tick -= 1;
        assert!(!valid(shifted));
        let mut unpaired = entries.clone();
        unpaired[i].state = None;
        assert!(!valid(unpaired));
    }
    let mut extra = entries.clone();
    extra.push(entries[2].clone());
    assert!(!valid(extra.clone()));
    extra[3] = ShotScheduleEntry {
        tick: 1200,
        shot: "settled.png".into(),
        state: Some("settled.json".into()),
    };
    assert!(valid(extra.clone()));
    extra[3].state = None;
    assert!(!valid(extra));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Ordinary,
    Disconnected,
    Stuck,
}

fn run(answer: Option<&str>, delivery: Delivery, prompt: bool) {
    let mut env = house(answer.unwrap_or("yes"));
    if answer.is_none() {
        env.remove(DebugVar::HouseAnswer.name());
    }
    let sel = select(&env, &[]);
    let probe = sel.input_probe().unwrap();
    let scratch = psiv_testkit::scratch_dir("house-answer");
    let store = SaveStore::new(scratch.join("saves"));
    let data = sandbox_data();
    Session::start(data.clone())
        .with_saves(store.clone())
        .new_game()
        .unwrap()
        .save_slot(0)
        .unwrap();
    let script = if prompt {
        "scene 0x003B\nbranch_choice @recover @leave\n@recover:\nset_flag event:0x05\nwait 180\nend\n@leave:\nset_flag event:0x06\nwait 180\nend\n"
    } else {
        "scene 0x003B\nwait 650\nend\n"
    };
    let scenes = compile_scenes(&[script]);
    let opts = BootOptions {
        store: Some(&store),
        mod_scenes: Some(&scenes),
        ..Default::default()
    };
    let boot = boot_session(data, &sel, &opts).unwrap();
    assert_eq!(boot.source, BootSource::LoadedSlot(0));
    let (assets, mut session, mut presenter) =
        with_stage(&psiv_testkit::sandbox_pack(), boot.session);
    let mut stepper = HarnessStepper::new(sel, ShotSchedule::Unset);
    let mut host_pad = Pad::NEUTRAL;
    for tick in 1..=622 {
        let Some(probe) = probe else {
            let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
            assert!(out.hooks.errors.is_empty(), "{:?}", out.hooks.errors);
            assert_eq!(out.pad, Some(Pad::NEUTRAL));
            continue;
        };
        let edge = probe.edge_at(tick);
        match (delivery, edge) {
            (Delivery::Disconnected, _) => (),
            (_, Some((b, true))) => host_pad = host_pad.with(b),
            (Delivery::Ordinary, Some((b, false))) => host_pad = host_pad.without(b),
            (Delivery::Stuck, _) => {
                host_pad = probe
                    .button_at(tick.saturating_sub(1))
                    .map_or(Pad::NEUTRAL, Pad::new)
            }
            _ => (),
        }
        let out = stepper.step(&mut session, &mut presenter, &assets, host_pad);
        assert_eq!(out.tick, tick);
        assert_eq!(out.pad, Some(host_pad), "input at {tick}");
        let missed = matches!((delivery, edge), (Delivery::Disconnected, Some((_, true))));
        let stuck = matches!((delivery, edge), (Delivery::Stuck, Some((_, false))));
        let wrong_choice = matches!(tick, 449 | 499)
            && (!prompt
                || (delivery == Delivery::Disconnected && tick == 499 && answer == Some("no")));
        let errors = &out.hooks.errors;
        assert_eq!(
            errors.len(),
            usize::from(missed) + usize::from(stuck) + usize::from(wrong_choice),
            "tick {tick}, {answer:?}: {errors:?}"
        );
        assert_eq!(errors.iter().any(|e| e.contains("host missed")), missed);
        assert_eq!(errors.iter().any(|e| e.contains("host left")), stuck);
        assert_eq!(
            errors.iter().any(|e| e.contains("expected ready")),
            wrong_choice
        );
    }
    let answered = prompt && answer.is_some() && delivery != Delivery::Disconnected;
    for (flag, yes) in [(0x05, true), (0x06, false)] {
        assert_eq!(
            session.runtime().game().is_set(Flag::event(flag)),
            answered && (answer == Some("yes")) == yes
        );
    }
}

#[test]
fn the_ordinary_pad_answers_a_live_prompt_and_a_disconnected_host_cannot() {
    for answer in ["yes", "no", "cancel"] {
        run(Some(answer), Delivery::Ordinary, true);
        run(Some(answer), Delivery::Disconnected, true);
    }
    run(Some("no"), Delivery::Stuck, true);
    run(Some("no"), Delivery::Ordinary, false);
    run(None, Delivery::Ordinary, true);
}
