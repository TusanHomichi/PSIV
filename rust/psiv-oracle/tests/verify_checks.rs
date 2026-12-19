//! CLI and synthetic pass/fail checks for `psiv-oracle verify-checks`.

use std::fs;
use std::path::Path;
use std::process::Command;

use psiv_oracle::checks::update_rng_seed;
use psiv_oracle::verify_checks::{check_battle_findings, check_findings};
use psiv_testkit::scratch_dir;

const BIN_EXE: &str = env!("CARGO_BIN_EXE_psiv-oracle");

fn write_csv(dir: &Path, name: &str, content: &str) {
    fs::write(dir.join(name), content).expect("write synthetic csv");
}

fn write_passing_findings_logs(out: &Path) {
    // 1. verify_run1.csv: byte-order proofs and sustained first control at f6456.
    let mut run1 = String::from(
        "frame,map_index,joy_held,game_mode,game_mode_routine,c1_x_px,c1_y_px,c1_facing,party_slots\n",
    );
    run1.push_str("401,0000,80,0000,0000,0,0,0,00FFFFFF\n");
    run1.push_str("640,0011,00,0000,0000,0,0,0,00FFFFFF\n");
    for f in 6456..(6456 + 120) {
        run1.push_str(&format!("{f},0013,00,000C,0000,768,288,0,00FFFFFF\n"));
    }
    write_csv(out, "verify_run1.csv", &run1);

    // 2. verify_walk.csv: 4 legs, each moving 16px in 8 frames (8.00 frames/cell).
    let mut walk = String::from("frame,mark,c1_x_px,c1_y_px\n");
    for (base, mark, axis, dir) in [
        (100_i64, "walk_down", 'y', 1_i64),
        (400, "walk_right", 'x', 1),
        (700, "walk_up", 'y', -1),
        (1000, "walk_left", 'x', -1),
    ] {
        let mut x = 100_i64;
        let mut y = 100_i64;
        walk.push_str(&format!("{},.,{x},{y}\n", base - 1));
        for i in 0..8_i64 {
            if axis == 'x' {
                x += 2 * dir;
            } else {
                y += 2 * dir;
            }
            let m = if i == 0 { mark } else { "." };
            walk.push_str(&format!("{},{m},{x},{y}\n", base + i));
        }
        walk.push_str(&format!("{},.,{x},{y}\n", base + 8));
    }
    write_csv(out, "verify_walk.csv", &walk);

    // 3. verify_talk.csv: Speak at f100 opens dialogue at f105 and stays open.
    let mut talk = String::from("frame,mark,windows_opened\n");
    for f in 100..400 {
        let m = if f == 100 { "speak" } else { "." };
        let w = if f >= 105 { "1" } else { "0" };
        talk.push_str(&format!("{f},{m},{w}\n"));
    }
    write_csv(out, "verify_talk.csv", &talk);

    // 4. verify_rng.csv: field_idle (2x/3x), walk_a (2x/3x), menu_idle (1x).
    let mut rng = String::from("frame,mark,rng_seed\n");
    let mut seed = 0x1234_5678_u32;
    for f in 100..=400 {
        let m = if f == 100 { "field_idle" } else { "." };
        rng.push_str(&format!("{f},{m},{seed:08X}\n"));
        let steps = if f == 150 { 3 } else { 2 };
        for _ in 0..steps {
            seed = update_rng_seed(seed);
        }
    }
    for f in 500..=800 {
        let m = if f == 500 { "menu_idle" } else { "." };
        rng.push_str(&format!("{f},{m},{seed:08X}\n"));
        seed = update_rng_seed(seed);
    }
    for f in 900..=996 {
        let m = if f == 900 { "walk_a" } else { "." };
        rng.push_str(&format!("{f},{m},{seed:08X}\n"));
        let steps = if f == 910 { 3 } else { 2 };
        for _ in 0..steps {
            seed = update_rng_seed(seed);
        }
    }
    write_csv(out, "verify_rng.csv", &rng);

    // 5. verify_objects.csv: slot 0 wanders (timer expires at 6458 -> 3 RNG calls).
    let mut header = String::from("frame,map_index,rng_seed");
    for i in 0..32 {
        header.push_str(&format!(
            ",o{i:02}_id,o{i:02}_timer,o{i:02}_x_px,o{i:02}_y_px"
        ));
    }
    header.push('\n');
    let mut obj = header;
    let mut s = 0x6EA5_6A13_u32;
    for f in 6456..=6460 {
        obj.push_str(&format!("{f},0013,{s:08X}"));
        let timer0 = if f == 6458 { 0 } else { 5 };
        for i in 0..32 {
            if i == 0 {
                obj.push_str(&format!(",0001,{timer0},16,32"));
            } else {
                obj.push_str(",0000,0,0,0");
            }
        }
        obj.push('\n');
        let calls = 2 + usize::from(timer0 == 0);
        for _ in 0..calls {
            s = update_rng_seed(s);
        }
    }
    write_csv(out, "verify_objects.csv", &obj);

    // 6. verify_alys.csv: party goes 00FFFFFF -> 0100FFFF at f7478.
    write_csv(
        out,
        "verify_alys.csv",
        "frame,party_slots\n\
         7477,00FFFFFF\n\
         7478,0100FFFF\n\
         7479,0100FFFF\n",
    );

    // 7. verify_beside.csv: matching text buffers at me+250 and mb+250.
    let mut beside_hdr = String::from("frame,mark,c1_facing");
    for i in 0..24 {
        beside_hdr.push_str(&format!(",tb{i:02}"));
    }
    beside_hdr.push('\n');
    let tb_vals = (0..24)
        .map(|i| format!("{i:02X}"))
        .collect::<Vec<_>>()
        .join(",");
    beside_hdr.push_str(&format!("100,speak_empty,0,{tb_vals}\n"));
    beside_hdr.push_str(&format!("350,.,0,{tb_vals}\n"));
    beside_hdr.push_str(&format!("500,speak_beside,2,{tb_vals}\n"));
    beside_hdr.push_str(&format!("750,.,2,{tb_vals}\n"));
    write_csv(out, "verify_beside.csv", &beside_hdr);

    // 8. verify_page.csv: 1/frame draws then stops well before +300.
    let mut page_hdr = String::from("frame,mark");
    for i in 0..24 {
        page_hdr.push_str(&format!(",tb{i:02}"));
    }
    page_hdr.push('\n');
    let zeros = ["00"; 24].join(",");
    page_hdr.push_str(&format!("100,speak,{zeros}\n"));
    for step in 1..=5_usize {
        let mut cells = vec!["00".to_owned(); 24];
        cells[0] = format!("{step:02X}");
        page_hdr.push_str(&format!("{},.,{}\n", 100 + step, cells.join(",")));
    }
    write_csv(out, "verify_page.csv", &page_hdr);

    // 9. verify_flags.csv
    write_csv(
        out,
        "verify_flags.csv",
        "frame,chestb2,tempb0,tempb1,tempb2,tempb3,extb3,game_mode_routine\n\
         100,00,00,00,00,00,00,0000\n\
         101,10,00,00,00,00,00,0000\n",
    );

    // 10. verify_roundtrip.csv
    write_csv(
        out,
        "verify_roundtrip.csv",
        "frame,chestb2,map_index,o00_id\n\
         100,00,0015,8184\n\
         110,10,0015,0000\n\
         120,00,0014,0000\n\
         130,00,0015,8184\n",
    );

    // 11. verify_chestmap.csv
    write_csv(
        out,
        "verify_chestmap.csv",
        "frame,mark,map_index,o00_id,o01_id,o01_timer,o02_id,o02_timer,inv0,extb3,chestb3\n\
         100,settle,0015,8184,00A0,0,00A0,0,00,00,00\n\
         110,open_chest,0015,8184,00A0,0,00A0,0,00,00,00\n\
         120,.,0015,8184,00A0,0,00A0,0,7D,80,00\n",
    );

    // 12. verify_chesttrip.csv
    let mut ext_hdr = String::from(
        "frame,mark,map_index,o01_id,o01_facing,o02_facing,game_mode_routine,inv1,chestb3",
    );
    for n in 0..32 {
        ext_hdr.push_str(&format!(",extb{n}"));
    }
    ext_hdr.push('\n');
    let ext_row = |f: i64, m: &str, map: &str, o1id: &str, o1f: &str, o2f: &str, gmr: &str| {
        let mut s = format!("{f},{m},{map},{o1id},{o1f},{o2f},{gmr},00,00");
        for n in 0..32 {
            s.push_str(if n == 3 { ",80" } else { ",00" });
        }
        s.push('\n');
        s
    };
    ext_hdr.push_str(&ext_row(1000, ".", "0015", "00A0", "0", "0", "0000"));
    ext_hdr.push_str(&ext_row(
        1050,
        "repress_same_visit",
        "0015",
        "00A0",
        "4",
        "0",
        "0024",
    ));
    ext_hdr.push_str(&ext_row(1200, "returned", "0014", "0000", "0", "0", "0000"));
    ext_hdr.push_str(&ext_row(1210, ".", "0015", "00A0", "4", "0", "0000"));
    write_csv(out, "verify_chesttrip.csv", &ext_hdr);

    // 13. verify_chest2.csv
    write_csv(
        out,
        "verify_chest2.csv",
        "frame,mark,extb3,chestb3,current_money\n\
         99,.,00,00,50\n\
         100,open_chest,00,00,50\n\
         105,.,40,00,150\n",
    );
}

fn write_passing_battle_logs(out: &Path) {
    // 1. verify_battle.csv
    write_csv(
        out,
        "verify_battle.csv",
        "frame,game_mode,e1_id,e1_hp,e1_atk,e1_dfs,e1_agi_bat,e1_str_bat,e1_dex_bat,battle_exp_total,chaz_exp,alys_exp,hahn_exp,current_money\n\
         24794,0010,10,25,16,2,6,18,8,0,0,0,0,100\n\
         24800,0014,10,25,16,2,6,18,8,12,0,0,0,100\n\
         24810,0014,10,25,16,2,6,18,8,24,0,0,0,100\n\
         24820,000C,10,25,16,2,6,18,8,24,8,8,8,106\n",
    );

    // 2. verify_battle2.csv
    let mut b2_hdr = String::from(
        "frame,game_mode,e1_id,e2_id,battle_exp_total,chaz_exp,alys_exp,hahn_exp,current_money",
    );
    for i in 0..9 {
        b2_hdr.push_str(&format!(",hit_{i:02}"));
    }
    b2_hdr.push('\n');
    let hits_none = ["FF"; 9].join(",");
    let hits_crit = "01,FF,FF,FF,FF,FF,FF,FF,FF";
    b2_hdr.push_str(&format!("1000,0010,9,10,0,0,0,0,100,{hits_none}\n"));
    b2_hdr.push_str(&format!("1010,0014,9,10,9,0,0,0,100,{hits_crit}\n"));
    b2_hdr.push_str(&format!("1020,0014,9,10,21,0,0,0,100,{hits_none}\n"));
    b2_hdr.push_str(&format!("1030,000C,9,10,21,7,7,7,105,{hits_none}\n"));
    write_csv(out, "verify_battle2.csv", &b2_hdr);

    // 3. verify_levelup.csv
    let mut lvl_hdr = String::from(
        "frame,game_mode,chaz_level,chaz_maxhp,chaz_maxtp,chaz_str,chaz_agi,chaz_dex,\
         chaz_atk,chaz_dfs,chaz_str_mod,chaz_agi_mod,chaz_dex_mod,chaz_mdef",
    );
    for i in 0..9 {
        lvl_hdr.push_str(&format!(",hit_{i:02}"));
    }
    lvl_hdr.push('\n');
    lvl_hdr.push_str("99,0010,1,25,10,8,7,5,18,5,1,2,3,4,00,FF,FF,FF,FF,FF,FF,FF,FF\n");
    lvl_hdr.push_str("100,0010,2,31,13,9,8,6,18,5,1,2,3,4,FF,FF,FF,FF,FF,FF,FF,FF,FF\n");
    write_csv(out, "verify_levelup.csv", &lvl_hdr);

    // 4. verify_escape.csv
    write_csv(
        out,
        "verify_escape.csv",
        "frame,mark,game_mode\n\
         500,confirm_run,0010\n\
         520,.,000C\n",
    );

    // 5. verify_defend.csv
    write_csv(
        out,
        "verify_defend.csv",
        "frame,mark,cmd0_index,alys_phys_prop,alys_phys_prop_save,chaz_phys_prop\n\
         100,confirm_defend,0,514,0,514\n\
         250,.,5,258,0,514\n\
         300,.,5,514,0,514\n",
    );
}

#[test]
fn cli_validation_and_missing_logs() {
    let help = Command::new(BIN_EXE)
        .args(["verify-checks", "--help"])
        .output()
        .expect("run help");
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("verify-checks"));

    for args in [
        ["verify-checks"].as_slice(),
        &["verify-checks", "findings"],
        &["verify-checks", "unknown", "out-dir"],
        &["verify-checks", "findings", "out-dir", "--bogus"],
        &["verify-checks", "findings", "out-dir", "--repo-root"],
    ] {
        let out = Command::new(BIN_EXE)
            .args(args)
            .output()
            .expect("run bad cli");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("usage:"),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let empty = scratch_dir("verify-checks-missing");
    for mode in ["findings", "battle-findings"] {
        let out = Command::new(BIN_EXE)
            .args([
                "verify-checks",
                mode,
                &empty.path().display().to_string(),
                "--repo-root",
                &empty.path().display().to_string(),
            ])
            .output()
            .expect("run missing logs");
        assert_eq!(out.status.code(), Some(1), "{mode}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("  FAIL  "),
            "{mode}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn synthetic_findings_and_battle_findings_pass_and_catch_failures() {
    let dir = scratch_dir("verify-checks-synthetic");
    write_passing_findings_logs(dir.path());
    write_passing_battle_logs(dir.path());

    let mut stdout = Vec::new();
    check_findings(dir.path(), dir.path(), &mut stdout).expect("synthetic findings pass");
    let text = String::from_utf8(stdout).expect("utf8");
    assert!(text.contains("  ok    word accessor: Field_Map_Index reads 0011 at f640"));
    assert!(text.contains("  skip  slot/pack mapping (runtime-pack not built)"));
    assert!(text.contains("  ok    chest flag 25 sets $FFFFF123 bit 6 at f105"));

    let mut battle_stdout = Vec::new();
    check_battle_findings(dir.path(), &mut battle_stdout).expect("synthetic battle findings pass");
    let btext = String::from_utf8(battle_stdout).expect("utf8");
    assert!(btext.contains("  ok    battle f24794-24810 on map $15"));
    assert!(btext.contains("  ok    defend: command 5 selected"));

    // Positive control: valid CLI invocation through the binary passes.
    let cli_ok = Command::new(BIN_EXE)
        .args([
            "verify-checks",
            "findings",
            &dir.path().display().to_string(),
            "--repo-root",
            &dir.path().display().to_string(),
        ])
        .output()
        .expect("run cli findings");
    assert!(
        cli_ok.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&cli_ok.stderr)
    );

    // Negative control: mutate Field_Map_Index and ensure findings fails cleanly.
    let run1 = fs::read_to_string(dir.path().join("verify_run1.csv")).unwrap();
    write_csv(dir.path(), "verify_run1.csv", &run1.replace("0011", "1100"));
    let err = check_findings(dir.path(), dir.path(), &mut Vec::new()).unwrap_err();
    assert!(
        err.contains("Field_Map_Index reads 1100 at f640, expected 0011"),
        "{err}"
    );

    // Negative control: mutate chaz_atk on level up and ensure stat-lag check fails.
    let lvl = fs::read_to_string(dir.path().join("verify_levelup.csv")).unwrap();
    write_csv(
        dir.path(),
        "verify_levelup.csv",
        &lvl.replace("100,0010,2,31,13,9,8,6,18", "100,0010,2,31,13,9,8,6,19"),
    );
    let berr = check_battle_findings(dir.path(), &mut Vec::new()).unwrap_err();
    assert!(
        berr.contains("equipment-derived stats refreshed on level up"),
        "{berr}"
    );
}

#[test]
fn synthetic_runtime_pack_checks_pass_and_catch_mismatches() {
    let dir = scratch_dir("verify-checks-pack");
    write_passing_findings_logs(dir.path());
    fs::create_dir_all(dir.path().join("runtime-pack").join("maps")).expect("mkdir maps");

    fs::write(
        dir.path()
            .join("runtime-pack")
            .join("maps")
            .join("013_PiataAcademy_F1.json"),
        r#"{"npcs":[{"x_pixels":16,"y_pixels":32,"object_id":1}]}"#,
    )
    .expect("write map json");

    let mut raw_hex = String::new();
    for n in 0..32 {
        raw_hex.push_str(if n == 3 { "80" } else { "00" });
    }
    fs::write(
        dir.path().join("runtime-pack").join("manifest.json"),
        format!(
            r#"{{"game_start":{{"flag_banks":{{"extended_event_flags":{{"raw_hex":"{raw_hex}"}}}}}}}}"#
        ),
    )
    .expect("write manifest json");

    let mut stdout = Vec::new();
    check_findings(dir.path(), dir.path(), &mut stdout).expect("findings with pack pass");
    let text = String::from_utf8(stdout).expect("utf8");
    assert!(text.contains("  ok    object slot i == pack npcs[i] for all 1 map $13 NPCs"));
    assert!(text.contains("  ok    new-game preload: $F120-$F13F matches the pack's game_start snapshot byte for byte (1 ids set)"));

    // Mutate manifest snapshot -> fails clearly.
    let bad_hex = raw_hex.replacen("80", "40", 1);
    fs::write(
        dir.path().join("runtime-pack").join("manifest.json"),
        format!(
            r#"{{"game_start":{{"flag_banks":{{"extended_event_flags":{{"raw_hex":"{bad_hex}"}}}}}}}}"#
        ),
    )
    .expect("write bad manifest json");
    let err = check_findings(dir.path(), dir.path(), &mut Vec::new()).unwrap_err();
    assert!(err.contains("pack's game_start snapshot says"), "{err}");
}

#[test]
fn missing_columns_and_bad_frames_fail_closed() {
    // 1. Dropping windows_opened from verify_talk.csv fails with missing column error.
    let talk_dir = scratch_dir("verify-checks-missing-talk");
    write_passing_findings_logs(talk_dir.path());
    write_csv(
        talk_dir.path(),
        "verify_talk.csv",
        "frame,mark\n100,speak\n105,.\n",
    );
    let err = check_findings(talk_dir.path(), talk_dir.path(), &mut Vec::new()).unwrap_err();
    assert!(
        err.contains("CSV row missing column 'windows_opened'"),
        "{err}"
    );

    // 2. Dropping o00_id from verify_objects.csv fails with missing column error.
    let obj_dir = scratch_dir("verify-checks-missing-obj");
    write_passing_findings_logs(obj_dir.path());
    write_csv(
        obj_dir.path(),
        "verify_objects.csv",
        "frame,map_index,rng_seed\n6456,0013,6EA56A13\n",
    );
    let err = check_findings(obj_dir.path(), obj_dir.path(), &mut Vec::new()).unwrap_err();
    assert!(err.contains("CSV row missing column 'o00_id'"), "{err}");

    // 3. Malformed frame in verify_alys.csv fails with invalid integer error.
    let alys_dir = scratch_dir("verify-checks-bad-alys-frame");
    write_passing_findings_logs(alys_dir.path());
    write_csv(
        alys_dir.path(),
        "verify_alys.csv",
        "frame,party_slots\nbad_frame,00FFFFFF\n7478,0100FFFF\n",
    );
    let err = check_findings(alys_dir.path(), alys_dir.path(), &mut Vec::new()).unwrap_err();
    assert!(err.contains("invalid integer"), "{err}");

    // 4. Dropping hit_00 from verify_levelup.csv fails with missing column error.
    let battle_dir = scratch_dir("verify-checks-missing-hit");
    write_passing_battle_logs(battle_dir.path());
    let mut lvl_hdr = String::from(
        "frame,game_mode,chaz_level,chaz_maxhp,chaz_maxtp,chaz_str,chaz_agi,chaz_dex,\
         chaz_atk,chaz_dfs,chaz_str_mod,chaz_agi_mod,chaz_dex_mod,chaz_mdef",
    );
    for i in 1..9 {
        lvl_hdr.push_str(&format!(",hit_{i:02}"));
    }
    lvl_hdr.push('\n');
    lvl_hdr.push_str("99,0010,1,25,10,8,7,5,18,5,1,2,3,4,FF,FF,FF,FF,FF,FF,FF,FF\n");
    lvl_hdr.push_str("100,0010,2,31,13,9,8,6,18,5,1,2,3,4,FF,FF,FF,FF,FF,FF,FF,FF\n");
    write_csv(battle_dir.path(), "verify_levelup.csv", &lvl_hdr);
    let err = check_battle_findings(battle_dir.path(), &mut Vec::new()).unwrap_err();
    assert!(err.contains("CSV row missing column 'hit_00'"), "{err}");
}
