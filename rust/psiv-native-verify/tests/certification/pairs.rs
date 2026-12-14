//! Pair table contract tests ported from `tests/test_certify.py` (`PairTableCase`).

use std::collections::BTreeSet;
use std::path::Path;

use psiv_native_verify::certification::recipes::{
    TAPE_27, TAPE_35, TAPE_38, TAPE_38_LOOP, TAPE_43, TAPE_43_TONE, TAPE_45, TAPE_46,
};
use psiv_native_verify::certification::{
    CERTIFY_FLAGS_PATH, CertifyFlags, ENDING_ENV, PAIRS, PREEMPTIVE_ENV, RECIPES, Region,
    SCENE_ENV, is_valid_sha256_hex, validate_pairs,
};
use serde_json::Value;

use crate::{
    BATTLE, BATTLE_OPENING, ECLIPSE_TORCH, ENCOUNTER_ENTRY, ENDING_LOOP, EVENT_BATTLE_ENTRY,
    EVENT_BATTLE_FIELD, EVENT_BATTLE_SWEEP, PREEMPTIVE, RYKROS_TONE, env_of, expected_names,
    pair_named,
};

#[test]
fn the_certified_pairs_are_present_once_in_order() {
    validate_pairs(PAIRS).unwrap();
    let actual: Vec<&str> = PAIRS.iter().map(|pair| pair.name).collect();
    assert_eq!(actual, expected_names());
}

#[test]
fn preemptive_pairs_preserve_the_measured_fixture_and_boundaries() {
    let frames = [24842, 24849, 24850, 24886, 24887, 24894, 24897, 24900];
    let pairs: Vec<_> = PAIRS
        .iter()
        .filter(|pair| PREEMPTIVE.contains(&pair.name))
        .collect();
    assert_eq!(pairs.len(), frames.len());
    for (pair, frame) in pairs.into_iter().zip(frames) {
        assert_eq!(pair.env_map().unwrap(), env_of(PREEMPTIVE_ENV));
        assert_eq!(pair.tick, frame - 24811);
        assert!(pair.oracle_frame.ends_with(&format!("frame_{frame}.png")));
        let recipe = pair.recipe.expect("preemptive recipe");
        assert_eq!(recipe.patches, ["24840:FFFFEF0C:58B4"]);
        assert!(recipe.frames.contains(&frame));
        assert_eq!(recipe.region, Some(Region::new(1, 1, 319, 223)));
    }
}

#[test]
fn the_six_original_pairs_keep_their_pins() {
    let battle = pair_named("battle-0x88");
    assert_eq!(
        (battle.tick, battle.oracle_frame),
        (200, "oracle/frames/frame_25000.png")
    );
    let camp = pair_named("camp-root");
    assert_eq!(
        (camp.tick, camp.oracle_frame),
        (60, "oracle/frames/frame_7675.png")
    );
    let title = pair_named("title");
    assert_eq!(
        (title.tick, title.oracle_frame),
        (480, "oracle/frames/title/frame_450.png")
    );
}

#[test]
fn battle_pairs_name_a_session_fixture_and_a_regenerable_frame() {
    let root = psiv_testkit::repo_root();
    for pair in PAIRS.iter().filter(|pair| BATTLE.contains(&pair.name)) {
        let env = pair.env_map().unwrap();
        assert!(
            env.contains_key("PSIV_DEBUG_BATTLE_WINDOW"),
            "{}",
            pair.name
        );
        let recipe = pair.recipe.expect("battle recipe");
        assert!(root.join(recipe.tape).is_file(), "{}", recipe.tape);
        assert!(
            pair.oracle_frame.starts_with("build/certify/oracle/"),
            "{}",
            pair.name
        );
    }
}

#[test]
fn the_ship_menu_pair_names_its_event_fixture_and_a_regenerable_frame() {
    let root = psiv_testkit::repo_root();
    let pair = pair_named("ship-menu");
    assert_eq!(
        pair.env_map().unwrap(),
        env_of(&[("PSIV_DEBUG_EVENT", "0x800D")])
    );
    let recipe = pair.recipe.expect("ship-menu recipe");
    assert_eq!(recipe, &TAPE_35);
    assert_eq!(pair.tick, 101);
    assert_eq!(
        pair.oracle_frame,
        "build/certify/oracle/ship-menu/frame_7293.png"
    );
    assert_eq!(
        pair.oracle_sha256,
        "af4aaf169ea283c1784dad98822f02adcaa64684ccd3a5d037596df58f3300b8"
    );
    assert!(root.join(recipe.tape).is_file());
    assert!(pair.oracle_frame.starts_with("build/certify/oracle/"));
    assert!(recipe.patches.contains(&"7200:FFFFECA8:800D"));
    assert!(recipe.patches.contains(&"7000:FFFFEC28:00BF"));
    assert!(recipe.patches.contains(&"7000:FFFFF101:80"));
}

#[test]
fn the_ending_pair_names_its_event_fixture_and_a_regenerable_frame() {
    let root = psiv_testkit::repo_root();
    let pair = pair_named("ending-elsydeon");
    let env = pair.env_map().unwrap();
    assert_eq!(
        env.get("PSIV_DEBUG_EVENT").map(String::as_str),
        Some("0x8021")
    );
    let recipe = pair.recipe.expect("ending recipe");
    assert_eq!(recipe, &TAPE_38);
    assert_eq!(env, env_of(ENDING_ENV));
    for &(scene_key, _) in SCENE_ENV {
        assert!(!env.contains_key(scene_key), "{scene_key}");
    }
    assert_eq!(pair.tick, 1744);
    assert_eq!(recipe.frames, [8930]);
    assert!(root.join(recipe.tape).is_file());
    assert!(pair.oracle_frame.starts_with("build/certify/oracle/"));
    assert!(recipe.patches.contains(&"7200:FFFFECA8:8021"));
    assert_eq!(recipe.region, None);
}

#[test]
fn event_battle_field_pairs_keep_the_press_and_covered_rows() {
    let expected = [
        (514_u64, 7800_u64, Region::new(24, 160, 272, 48)),
        (514, 7800, Region::new(40, 104, 48, 48)),
        (515, 7801, Region::new(0, 104, 320, 16)),
        (519, 7805, Region::new(0, 72, 320, 80)),
        (526, 7812, Region::new(0, 16, 320, 192)),
    ];
    let pairs: Vec<_> = PAIRS
        .iter()
        .filter(|pair| EVENT_BATTLE_FIELD.contains(&pair.name))
        .collect();
    assert_eq!(pairs.len(), expected.len());
    let mut expected_env = env_of(SCENE_ENV);
    expected_env.insert("PSIV_DEBUG_EVENT".into(), "0x7D".into());
    for (pair, (tick, number, region)) in pairs.into_iter().zip(expected) {
        assert_eq!(pair.env_map().unwrap(), expected_env, "{}", pair.name);
        assert_eq!(pair.tick, tick, "{}", pair.name);
        assert!(
            pair.oracle_frame.ends_with(&format!("frame_{number}.png")),
            "{}",
            pair.name
        );
        let recipe = pair.recipe.expect("event battle field recipe");
        assert!(recipe.frames.contains(&number), "{}", pair.name);
        assert_eq!(recipe.patches, TAPE_45.patches, "{}", pair.name);
        assert_eq!(recipe.region, Some(region), "{}", pair.name);
    }
}

#[test]
fn the_event_battle_entry_pairs_share_the_last_pages_run() {
    let page = pair_named("retained-window-page");
    let page_env = page.env_map().unwrap();
    let page_recipe = page.recipe.expect("retained-window-page recipe");
    let wanted: Vec<&str> = EVENT_BATTLE_ENTRY
        .into_iter()
        .chain(EVENT_BATTLE_SWEEP)
        .collect();
    let mut frames = Vec::new();
    for pair in PAIRS.iter().filter(|pair| wanted.contains(&pair.name)) {
        assert_eq!(pair.env_map().unwrap(), page_env, "{}", pair.name);
        let recipe = pair.recipe.expect("event battle entry recipe");
        assert_eq!(recipe.patches, page_recipe.patches, "{}", pair.name);
        assert_eq!(
            recipe.region,
            Some(Region::new(1, 1, 319, 223)),
            "{}",
            pair.name
        );
        let number = pair.oracle_frame_number().unwrap();
        assert_eq!(number - pair.tick, 7286, "{}", pair.name);
        assert!(recipe.frames.contains(&number), "{}", pair.name);
        frames.push(number);
    }
    assert_eq!(frames, [7814, 7840, 7857, 7859, 7863, 7870, 7873]);
    assert_eq!(page.tick + 7286, 7797);
}

#[test]
fn the_teleport_pair_certifies_its_window_region_only() {
    let root = psiv_testkit::repo_root();
    let pair = pair_named("teleport-towns");
    assert_eq!(
        pair.env_map().unwrap(),
        env_of(&[("PSIV_DEBUG_CAMP", "telepipe")])
    );
    let recipe = pair.recipe.expect("teleport-towns recipe");
    assert!(root.join(recipe.tape).is_file());
    assert!(pair.oracle_frame.starts_with("build/certify/oracle/"));
    assert_eq!(recipe.region, Some(Region::new(144, 104, 112, 96)));

    let cropped: Vec<&str> = PAIRS
        .iter()
        .filter(|entry| entry.region().is_some())
        .map(|entry| entry.name)
        .collect();
    let mut expected_cropped = vec!["anger-tower-barrier", "ending-elsydeon-tone"];
    expected_cropped.extend_from_slice(&ENDING_LOOP);
    expected_cropped.extend_from_slice(&[
        "teleport-towns",
        "teleport-message",
        "teleport-close",
        "teleport-close-towns",
        "recovery-flash",
    ]);
    expected_cropped.extend_from_slice(&RYKROS_TONE);
    expected_cropped.extend_from_slice(&["zio-barrier-ramp", "retained-window-page"]);
    expected_cropped.extend_from_slice(&EVENT_BATTLE_FIELD);
    expected_cropped.extend_from_slice(&EVENT_BATTLE_ENTRY);
    expected_cropped.extend_from_slice(&EVENT_BATTLE_SWEEP);
    expected_cropped.extend_from_slice(&BATTLE_OPENING);
    expected_cropped.extend_from_slice(&ENCOUNTER_ENTRY);
    expected_cropped.extend_from_slice(&ECLIPSE_TORCH);
    expected_cropped.extend_from_slice(&PREEMPTIVE);
    assert_eq!(cropped, expected_cropped);

    let message = pair_named("teleport-message");
    assert_eq!(message.region(), Some(Region::new(56, 168, 208, 40)));

    let close_msg = pair_named("teleport-close");
    let close_towns = pair_named("teleport-close-towns");
    assert_eq!(close_msg.region(), message.region());
    assert_eq!(close_towns.region(), recipe.region);
    for close_pair in [close_msg, close_towns] {
        assert_eq!(
            close_pair.env_map().unwrap(),
            env_of(&[("PSIV_DEBUG_CAMP", "telepipe-close")])
        );
        assert_eq!(
            close_pair.recipe.expect("close recipe").frames,
            [8325 + close_pair.tick]
        );
    }
}

#[test]
fn battle_pairs_pin_the_enemy_clock_the_oracle_receipt_names() {
    for name in [
        "battle-strip",
        "battle-tech",
        "battle-status",
        "battle-status-2",
    ] {
        let env = pair_named(name).env_map().unwrap();
        assert!(env.contains_key("PSIV_DEBUG_BATTLE_PHASE"), "{name}");
    }
}

#[test]
fn table_palette_pairs_capture_active_rows_and_real_scene_art() {
    let rykros = pair_named("rykros-palette-cycle");
    let zio = pair_named("zio-barrier-ramp");
    let portrait = pair_named("rykros-portrait");

    let rykros_env = rykros.env_map().unwrap();
    let zio_env = zio.env_map().unwrap();
    let portrait_env = portrait.env_map().unwrap();
    assert_eq!(
        (
            rykros_env.get("PSIV_DEBUG_EVENT").map(String::as_str),
            rykros.tick
        ),
        (Some("0x801b"), 1327)
    );
    assert_eq!(
        (
            zio_env.get("PSIV_DEBUG_EVENT").map(String::as_str),
            zio.tick
        ),
        (Some("0x30"), 290)
    );
    assert_eq!(
        zio_env.get("PSIV_DEBUG_EVENT_FRAME").map(String::as_str),
        Some("42")
    );
    assert_eq!(rykros.region(), None);
    assert_eq!(
        (
            portrait_env.get("PSIV_DEBUG_EVENT").map(String::as_str),
            portrait.tick
        ),
        (Some("0x801b"), 1004)
    );
    assert_eq!(
        portrait.oracle_frame,
        "build/certify/oracle/rykros-portrait/frame_8216.png"
    );
    assert_eq!(portrait.region(), None);
    let rykros_recipe = rykros.recipe.expect("rykros recipe");
    let zio_recipe = zio.recipe.expect("zio recipe");
    assert_eq!(zio_recipe.region, Some(Region::new(1, 1, 319, 223)));
    assert_eq!(rykros_recipe.frames, [8580]);
    assert_eq!(zio_recipe.frames, [7462]);
    assert_eq!(
        rykros_recipe.patches,
        ["7200:FFFFECA8:801B", "7200:FFFFEC20:000C"]
    );
    assert_eq!(
        &zio_recipe.patches[zio_recipe.patches.len() - 2..],
        ["7202:FFFFECA8:0030", "7202:FFFFEC20:000C"]
    );
}

#[test]
fn the_retained_window_pair_certifies_its_box_from_its_event_fixture() {
    let root = psiv_testkit::repo_root();
    let pair = pair_named("retained-window-page");
    let mut expected_env = env_of(SCENE_ENV);
    expected_env.insert("PSIV_DEBUG_EVENT".into(), "0x7D".into());
    assert_eq!(pair.env_map().unwrap(), expected_env);
    let recipe = pair.recipe.expect("retained-window-page recipe");
    assert_eq!(recipe, &TAPE_45);
    assert_eq!((pair.tick, recipe.frames), (511, &[7797][..]));
    assert_eq!(
        pair.oracle_frame,
        "build/certify/oracle/retained-window-page/frame_7797.png"
    );
    assert!(root.join(recipe.tape).is_file());
    assert_eq!(
        &recipe.patches[recipe.patches.len() - 2..],
        ["7224:FFFFECA8:007D", "7224:FFFFEC20:000C"]
    );
    assert!(recipe.patches.contains(&"7000:FFFFEC28:0073"));
    assert_eq!(recipe.region, Some(Region::new(24, 160, 272, 48)));
}

#[test]
fn eclipse_torch_pairs_certify_both_white_flashes_from_one_fixture() {
    let root = psiv_testkit::repo_root();
    let flashes: Vec<_> = PAIRS
        .iter()
        .filter(|pair| ECLIPSE_TORCH.contains(&pair.name))
        .collect();
    assert_eq!(
        flashes.iter().map(|pair| pair.name).collect::<Vec<_>>(),
        ECLIPSE_TORCH
    );
    let mut expected_env = env_of(SCENE_ENV);
    expected_env.insert("PSIV_DEBUG_EVENT".into(), "0x47".into());
    expected_env.insert("PSIV_DEBUG_EVENT_FRAME".into(), "35".into());
    for pair in &flashes {
        assert_eq!(pair.env_map().unwrap(), expected_env, "{}", pair.name);
        let recipe = pair.recipe.expect("eclipse torch recipe");
        assert_eq!(recipe, &TAPE_46);
        assert!(
            pair.oracle_frame
                .starts_with("build/certify/oracle/eclipse-torch-white/")
        );
    }
    assert!(root.join(TAPE_46.tape).is_file());
    assert!(TAPE_46.patches.contains(&"7000:FFFFEC28:0001"));
    assert!(TAPE_46.patches.contains(&"7000:FFFFF400:0001"));
    assert_eq!(
        &TAPE_46.patches[TAPE_46.patches.len() - 2..],
        ["7224:FFFFECA8:0047", "7224:FFFFEC20:000C"]
    );
    assert_eq!(TAPE_46.region, Some(Region::new(1, 1, 319, 223)));
    assert_eq!(
        flashes.iter().map(|pair| pair.tick).collect::<Vec<_>>(),
        [159, 200]
    );
    assert_eq!(TAPE_46.frames, [7355, 7396]);
    assert_eq!(flashes[0].oracle_sha256, flashes[1].oracle_sha256);
}

#[test]
fn rykros_tone_pairs_share_one_run_and_pin_each_plateau() {
    let tone: Vec<_> = PAIRS
        .iter()
        .filter(|pair| RYKROS_TONE.contains(&pair.name))
        .collect();
    assert_eq!(
        tone.iter().map(|pair| pair.name).collect::<Vec<_>>(),
        RYKROS_TONE
    );
    let mut expected_env = env_of(SCENE_ENV);
    expected_env.insert("PSIV_DEBUG_EVENT".into(), "0x801b".into());
    for pair in &tone {
        assert_eq!(pair.env_map().unwrap(), expected_env, "{}", pair.name);
        let recipe = pair.recipe.expect("rykros tone recipe");
        assert_eq!(recipe, &TAPE_43_TONE);
        assert!(
            pair.oracle_frame
                .starts_with("build/certify/oracle/rykros-tone/")
        );
    }
    assert_eq!(
        tone.iter().map(|pair| pair.tick).collect::<Vec<_>>(),
        [929, 945, 970, 989]
    );
    assert_eq!(
        tone.iter()
            .map(|pair| pair.oracle_frame)
            .collect::<Vec<_>>(),
        [
            "build/certify/oracle/rykros-tone/frame_8141.png",
            "build/certify/oracle/rykros-tone/frame_8157.png",
            "build/certify/oracle/rykros-tone/frame_8185.png",
            "build/certify/oracle/rykros-tone/frame_8201.png",
        ]
    );
    assert_eq!(TAPE_43_TONE.frames, [8141, 8157, 8185, 8201]);
    assert_eq!(TAPE_43_TONE.patches, TAPE_43.patches);
    assert_eq!(TAPE_43_TONE.tape, TAPE_43.tape);
    assert_eq!(TAPE_43_TONE.region, Some(Region::new(1, 1, 319, 223)));
    assert_eq!(tone[0].oracle_sha256, tone[3].oracle_sha256);
}

#[test]
fn ending_loop_pairs_share_one_run_at_one_tick_offset() {
    let loop_pairs: Vec<_> = PAIRS
        .iter()
        .filter(|pair| ENDING_LOOP.contains(&pair.name))
        .collect();
    assert_eq!(
        loop_pairs.iter().map(|pair| pair.name).collect::<Vec<_>>(),
        ENDING_LOOP
    );
    for pair in &loop_pairs {
        assert_eq!(pair.env_map().unwrap(), env_of(ENDING_ENV), "{}", pair.name);
        let recipe = pair.recipe.expect("ending loop recipe");
        assert_eq!(recipe, &TAPE_38_LOOP);
        assert_eq!(recipe.tape, TAPE_38.tape);
        assert_eq!(recipe.patches, TAPE_38.patches);
        let expected_frame = format!(
            "build/certify/oracle/ending-tone-loop/frame_{}.png",
            pair.tick + 7236
        );
        assert_eq!(pair.oracle_frame, expected_frame.as_str());
        assert!(recipe.frames.contains(&(pair.tick + 7236)));
    }
    assert_eq!(
        loop_pairs.iter().map(|pair| pair.tick).collect::<Vec<_>>(),
        [2657, 2674, 2714]
    );
    assert_eq!(TAPE_38_LOOP.frames, [9893, 9910, 9950]);
    assert_eq!(TAPE_38_LOOP.region, Some(Region::new(1, 1, 319, 223)));
    assert!(
        RECIPES
            .iter()
            .all(|recipe| recipe.name != "TAPE_38_LOOP_RISE")
    );
}

#[test]
fn every_pair_pins_a_sha256_and_a_positive_tick() {
    for pair in PAIRS {
        assert!(is_valid_sha256_hex(pair.oracle_sha256), "{}", pair.name);
        assert!(pair.tick > 0, "{}", pair.name);
        assert!(pair.oracle_frame.ends_with(".png"), "{}", pair.name);
        assert!(pair.env_map().is_ok(), "{}", pair.name);
    }
}

#[test]
fn opening_goes_through_the_real_title_start() {
    for pair in PAIRS.iter().filter(|pair| pair.name.starts_with("opening")) {
        let env = pair.env_map().unwrap();
        assert_eq!(
            env.get("PSIV_DEBUG_TITLE_AUTOSTART").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            env.get("PSIV_DEBUG_TITLE_SHOT").map(String::as_str),
            Some("1")
        );
        assert!(!env.contains_key("PSIV_DEBUG_EVENT"));
        let recipe = pair.recipe.expect("opening recipe");
        assert_eq!(recipe, &TAPE_27);
    }
}

#[test]
fn opening_pairs_share_one_regeneration_run() {
    let mut names: Vec<&str> = PAIRS
        .iter()
        .filter(|pair| pair.name.starts_with("opening"))
        .map(|pair| {
            Path::new(pair.oracle_frame)
                .file_name()
                .and_then(|name| name.to_str())
                .expect("opening filename")
        })
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["frame_4000.png", "frame_5200.png"]);
    assert_eq!(TAPE_27.frames, [4000, 5200]);
}

#[test]
fn recipes_name_their_own_frame() {
    let root = psiv_testkit::repo_root();
    for pair in PAIRS {
        if let Some(recipe) = pair.recipe {
            let number = pair.oracle_frame_number().unwrap();
            assert!(recipe.frames.contains(&number), "{}", pair.name);
            assert!(recipe.tape.starts_with("oracle/tapes/"), "{}", pair.name);
            assert!(root.join(recipe.tape).is_file(), "{}", recipe.tape);
        }
    }
}

#[test]
fn xvfb_args_and_godot_flags_come_from_certify_flags_json() {
    let root = psiv_testkit::repo_root();
    let on_disk = std::fs::read_to_string(root.join(CERTIFY_FLAGS_PATH)).unwrap();
    let raw: Value = serde_json::from_str(&on_disk).unwrap();
    let keys: BTreeSet<&str> = raw
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, BTreeSet::from(["xvfb_args", "godot_flags"]));

    let parsed_disk = CertifyFlags::parse(&on_disk).unwrap();
    let bundled = CertifyFlags::bundled().unwrap();
    assert_eq!(bundled, parsed_disk);
    assert_eq!(
        bundled.xvfb_args,
        ["-screen", "0", "640x480x24", "-nolisten", "tcp"]
    );
    assert_eq!(
        bundled.godot_flags,
        [
            "--display-driver",
            "x11",
            "--rendering-method",
            "gl_compatibility",
            "--rendering-driver",
            "opengl3",
            "--audio-driver",
            "Dummy",
            "--fixed-fps",
            "60",
        ]
    );
}
