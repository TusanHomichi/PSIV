//! Evidence must remain independent of the host's own success claim.
use std::fs;

use psiv_native_verify::ending::EndingScene;
use serde_json::{Value, json};

use super::controls::assert_bevy_case_rejected;
use super::{
    FakeBevyHostOpts, build_bevy_receipt, canonical_dir, scene_bevy_captures, scene_pairs,
    scene_plan, valid_adapter,
};
use crate::EndingFixture;
use crate::pipeline_and_controls::{setup_fake_oracle_copying, write_oracle_and_capture_fixtures};

fn reject(
    scene: EndingScene,
    name: &str,
    change: impl FnOnce(&mut Value),
    script: &str,
    code: i32,
) {
    let f = EndingFixture::new(name);
    let temp = canonical_dir(&f.checkout.dir);
    let root = canonical_dir(&f.checkout.source);
    let pairs = scene_pairs(scene);
    let plan = scene_plan(scene, &pairs);
    let fixtures = write_oracle_and_capture_fixtures(&temp, &pairs);
    let oracle = setup_fake_oracle_copying(&temp, &fixtures);
    let mut rows = scene_bevy_captures(scene, &pairs);
    change(&mut rows);
    let case = temp.join(name);
    let dir = case.join("receipt");
    let receipt = build_bevy_receipt(&dir, &pairs, &rows, valid_adapter());
    assert_bevy_case_rejected(
        &root,
        &case,
        name,
        &plan,
        &oracle,
        &FakeBevyHostOpts::new(&fixtures)
            .with_captures(&rows)
            .with_bevy_receipt(&receipt)
            .with_extra(script)
            .with_exit(code),
    );
    if name.starts_with("planted-") {
        assert_eq!(
            fs::read_to_string(dir.join("untrusted-0/receipt.json")).unwrap(),
            r#"{"pass":true}"#
        );
    }
}

#[test]
fn matching_reports_cannot_claim_a_phase_before_the_debug_event() {
    reject(
        EndingScene::Staff,
        "event-has-not-fired",
        |rows| rows[0]["tick"] = json!(1),
        "",
        0,
    );
}

#[test]
fn matching_reports_cannot_claim_staff_after_the_deadline() {
    reject(
        EndingScene::Staff,
        "late-staff",
        |rows| rows[5]["tick"] = json!(45_001),
        "",
        0,
    );
}

#[test]
fn matching_reports_cannot_claim_credits_after_the_deadline() {
    reject(
        EndingScene::Credits,
        "late-credits",
        |rows| rows[7]["tick"] = json!(62_001),
        "",
        0,
    );
}

#[test]
fn a_host_supplied_verdict_is_retained_outside_the_authoritative_path() {
    for (name, code) in [("planted-success", 0), ("planted-error", 7)] {
        reject(
            EndingScene::Staff,
            name,
            |_| {},
            r#"printf '%s' '{"pass":true}' > "$out_dir/receipt.json"
"#,
            code,
        );
    }
}

#[test]
fn the_host_cannot_change_its_inputs_or_create_saves() {
    for (name, script) in [
        (
            "other-pack-file",
            r#"printf changed > "$PSIV_RUNTIME_PACK/unrelated""#,
        ),
        ("host-file", r#"printf '\n# changed\n' >> "$0""#),
        (
            "unexpected-save",
            r#"printf save > "$PSIV_SAVE_DIR/slot_2.sram""#,
        ),
        (
            "replace-saves",
            r#"mv "$PSIV_SAVE_DIR" "$out_dir/original-saves" && mkdir -m 700 "$PSIV_SAVE_DIR""#,
        ),
        (
            "repeated-key",
            r#"sed 's/"tick": 101/"tick": 5, "tick": 101/' "$out_dir/captures.json" > "$out_dir/changed" && mv "$out_dir/changed" "$out_dir/captures.json""#,
        ),
    ] {
        reject(EndingScene::Staff, name, |_| {}, &format!("{script}\n"), 0);
    }
}

#[test]
fn the_live_host_must_keep_saves_private() {
    reject(
        EndingScene::Staff,
        "public-saves",
        |_| {},
        "chmod 0777 \"$PSIV_SAVE_DIR\"\n",
        0,
    );
}

#[test]
fn oracle_artifacts_cannot_be_substituted_by_identical_native_pixels() {
    for link in [
        "ln -s \"$out_dir/before.png\"",
        "ln \"$out_dir/before.png\"",
    ] {
        let change = format!(
            "oracle=\"$out_dir/oracle/frame_42503.png\"\nrm \"$oracle\"\n{link} \"$oracle\"\n"
        );
        reject(EndingScene::Staff, "aliased-oracle", |_| {}, &change, 0);
    }
}
