//! Negative controls for the headless Bevy Ending verifier (`staff` and
//! `credits`).
//!
//! Every case starts from a known-passing synthetic Bevy capture fixture and
//! breaks one specific claim (viewport/surface, state/phase with identical
//! pixels, tick/path/schema, RGB24 digest, count/readbacks/adapter, missing or
//! replaced/symlinked/pre-existing artifact, failing exit/timeout, inexact
//! RMSE, or deliberate wrong-phase comparison) and asserts that
//! `run_ending_with_plan` fails closed without publishing `receipt.json`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use psiv_native_verify::certification::{CompareBackend, collect_git_provenance};
use psiv_native_verify::ending::{
    Ending, EndingError, EndingRunConfig, EndingScene, run_ending_with_plan,
};
use psiv_native_verify::sha256;
use psiv_pack::png::{encode_indexed, encode_rgb};
use serde_json::{Value, json};

use crate::pipeline_and_controls::{setup_fake_oracle_copying, write_oracle_and_capture_fixtures};
use crate::{
    EndingFixture, SyntheticPair, fixture_env, sh_single_quote, synthetic_credits_pairs,
    synthetic_credits_plan, synthetic_staff_pairs, synthetic_staff_plan, write_executable,
};

use super::{
    FakeBevyHostOpts, RETAIL_H, RETAIL_W, build_bevy_receipt, canonical_dir, flip_pixel_lsb,
    rgb24_sha256, scene_bevy_captures, scene_pairs, scene_plan, setup_fake_bevy_host,
    valid_adapter,
};

/// Run one negative-control subcase in an isolated subdirectory under `scratch`
/// and assert that `run_ending_with_plan` returns `EndingError::Runtime` and
/// never publishes `receipt.json`.
pub(super) fn assert_bevy_case_rejected(
    repo_root: &Path,
    case_dir: &Path,
    label: &str,
    plan: &Ending<'_, SyntheticPair>,
    fake_oracle: &Path,
    opts: &FakeBevyHostOpts<'_>,
) -> (EndingError, PathBuf) {
    fs::create_dir_all(case_dir).expect("create negative-control case dir");
    let receipt_dir = case_dir.join("receipt");
    let fake_host = setup_fake_bevy_host(case_dir, "fake-bevy", opts);
    let config = EndingRunConfig::for_bevy(repo_root, &fake_host)
        .expect("for_bevy config")
        .with_oracle_host(fake_oracle)
        .with_inherited_env(fixture_env());
    let Err(err) = run_ending_with_plan(
        plan,
        &receipt_dir,
        collect_git_provenance(repo_root),
        &config,
    ) else {
        panic!("negative control must fail closed: {label}");
    };
    assert!(
        matches!(err, EndingError::Runtime(_)),
        "{label}: expected EndingError::Runtime, got {err:?}"
    );
    assert!(
        !receipt_dir.join("receipt.json").exists(),
        "{label}: receipt.json must not exist on failure"
    );
    (err, receipt_dir)
}

#[test]
fn bevy_viewport_and_surface_controls_fail_closed() {
    // 1. Godot [1280, 800] viewport in captures.json fails on both staff and credits.
    for scene in [EndingScene::Staff, EndingScene::Credits] {
        let fixture = EndingFixture::new(&format!("ending-bevy-neg-vp-{}", scene.as_str()));
        let scratch = canonical_dir(&fixture.checkout.dir);
        let repo_root = canonical_dir(&fixture.checkout.source);
        let pairs = scene_pairs(scene);
        let plan = scene_plan(scene, &pairs);
        let png_fixtures = write_oracle_and_capture_fixtures(&scratch, &pairs);
        let fake_oracle = setup_fake_oracle_copying(&scratch, &png_fixtures);

        let mut bad_captures = scene_bevy_captures(scene, &pairs);
        for row in bad_captures.as_array_mut().unwrap() {
            row["viewport"] = json!([1280, 800]);
        }
        let case_dir = scratch.join("godot-viewport");
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt = build_bevy_receipt(&receipt_dir, &pairs, &bad_captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            &format!("{}-godot-1280x800-viewport", scene.as_str()),
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_captures(&bad_captures)
                .with_bevy_receipt(&bevy_receipt),
        );
    }

    // 2. Malformed/missing viewport, 1280x800 PNG surface, and indexed PNG surface fail closed.
    let fixture = EndingFixture::new("ending-bevy-neg-surface");
    let scratch = canonical_dir(&fixture.checkout.dir);
    let repo_root = canonical_dir(&fixture.checkout.source);
    let pairs = synthetic_staff_pairs();
    let plan = synthetic_staff_plan(&pairs);
    let base_captures = scene_bevy_captures(EndingScene::Staff, &pairs);
    let png_fixtures = write_oracle_and_capture_fixtures(&scratch, &pairs);
    let fake_oracle = setup_fake_oracle_copying(&scratch, &png_fixtures);

    let viewport_mutations: [(&str, Option<Value>); 3] = [
        ("viewport-extra-dim", Some(json!([320, 224, 1]))),
        ("viewport-scaled", Some(json!([640, 448]))),
        ("viewport-missing", None),
    ];
    for (name, replacement) in viewport_mutations {
        let mut captures = base_captures.clone();
        match replacement {
            Some(val) => captures[1]["viewport"] = val,
            None => {
                captures[1].as_object_mut().unwrap().remove("viewport");
            }
        }
        let case_dir = scratch.join(name);
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt = build_bevy_receipt(&receipt_dir, &pairs, &captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            name,
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_captures(&captures)
                .with_bevy_receipt(&bevy_receipt),
        );
    }

    // 1280x800 capture PNG with matching RGB24 SHA-256 and [320, 224] captures.json
    // must still fail even though psiv-compare can downscale 1280x800.
    {
        let case_dir = scratch.join("png-1280x800");
        let case_fx = write_oracle_and_capture_fixtures(&case_dir, &pairs);
        let big_pixels = vec![240u8; 1280 * 800 * 3];
        let big_png = encode_rgb(1280, 800, &big_pixels).expect("encode 1280x800 PNG");
        fs::write(case_fx.join("before.png"), &big_png).expect("write 1280x800 before.png");
        let receipt_dir = case_dir.join("receipt");
        let mut bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        bevy_receipt["captures"][0]["rgb_sha256"] = json!(sha256(&big_pixels));
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "png-1280x800",
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&case_fx)
                .with_captures(&base_captures)
                .with_bevy_receipt(&bevy_receipt),
        );
    }

    // Indexed 320x224 PNG with matching decoded RGB24 SHA-256 cannot substitute
    // for a native RGB24 Bevy capture.
    {
        let case_dir = scratch.join("png-indexed");
        let case_fx = write_oracle_and_capture_fixtures(&case_dir, &pairs);
        let indexed = encode_indexed(
            RETAIL_W as u32,
            RETAIL_H as u32,
            &vec![0; RETAIL_W * RETAIL_H],
            &[[240, 240, 240]],
            &[],
        )
        .expect("encode indexed 320x224 PNG");
        assert_eq!(rgb24_sha256(&indexed), rgb24_sha256(&pairs[0].png));
        fs::write(case_fx.join("before.png"), &indexed).expect("write indexed before.png");
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "png-indexed",
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&case_fx)
                .with_captures(&base_captures)
                .with_bevy_receipt(&bevy_receipt),
        );
    }
}

#[test]
fn bevy_same_pixels_wrong_state_or_phase_fail_for_staff_and_credits() {
    // Staff: exact matching pixels and valid bevy.json, but wrong state/phase metadata.
    {
        let fixture = EndingFixture::new("ending-bevy-neg-staff-state");
        let scratch = canonical_dir(&fixture.checkout.dir);
        let repo_root = canonical_dir(&fixture.checkout.source);
        let pairs = synthetic_staff_pairs();
        let plan = synthetic_staff_plan(&pairs);
        let base_captures = scene_bevy_captures(EndingScene::Staff, &pairs);
        let png_fixtures = write_oracle_and_capture_fixtures(&scratch, &pairs);
        let fake_oracle = setup_fake_oracle_copying(&scratch, &png_fixtures);

        let mut wrong_word47 = base_captures.clone();
        wrong_word47[2]["word47"] = json!(0xEEE);

        let mut cleared_still_visible = base_captures.clone();
        cleared_still_visible[5]["visible"] = json!(true);

        let mut reordered_phases = base_captures.clone();
        reordered_phases.as_array_mut().unwrap().swap(0, 1);
        reordered_phases[0]["tick"] = json!(101);
        reordered_phases[1]["tick"] = json!(102);

        let mut missing_word47 = base_captures.clone();
        missing_word47[2].as_object_mut().unwrap().remove("word47");

        let mut non_increasing_tick = base_captures.clone();
        non_increasing_tick[2]["tick"] = json!(102);

        for (name, captures) in [
            ("staff-wrong-word47", wrong_word47),
            ("staff-cleared-visible", cleared_still_visible),
            ("staff-reordered-phases", reordered_phases),
            ("staff-missing-word47", missing_word47),
            ("staff-non-increasing-tick", non_increasing_tick),
        ] {
            let case_dir = scratch.join(name);
            let receipt_dir = case_dir.join("receipt");
            let bevy_receipt = build_bevy_receipt(&receipt_dir, &pairs, &captures, valid_adapter());
            assert_bevy_case_rejected(
                &repo_root,
                &case_dir,
                name,
                &plan,
                &fake_oracle,
                &FakeBevyHostOpts::new(&png_fixtures)
                    .with_captures(&captures)
                    .with_bevy_receipt(&bevy_receipt),
            );
        }
    }

    // Credits: exact matching pixels and valid bevy.json, but wrong scroll/stage/CRAM state.
    {
        let fixture = EndingFixture::new("ending-bevy-neg-credits-state");
        let scratch = canonical_dir(&fixture.checkout.dir);
        let repo_root = canonical_dir(&fixture.checkout.source);
        let pairs = synthetic_credits_pairs();
        let plan = synthetic_credits_plan(&pairs);
        let base_captures = scene_bevy_captures(EndingScene::Credits, &pairs);
        let png_fixtures = write_oracle_and_capture_fixtures(&scratch, &pairs);
        let fake_oracle = setup_fake_oracle_copying(&scratch, &png_fixtures);

        let mut wrong_stage = base_captures.clone();
        wrong_stage[2]["stage"] = json!(1);

        let mut wrong_column_scroll = base_captures.clone();
        wrong_column_scroll[2]["column_scroll"] = json!(false);

        let mut wrong_fg_y = base_captures.clone();
        wrong_fg_y[2]["fg_y"] = json!(0);

        let mut wrong_cram_word50 = base_captures.clone();
        wrong_cram_word50[7]["word50"] = json!(0x08EE);

        let mut non_increasing_tick = base_captures.clone();
        non_increasing_tick[3]["tick"] = json!(103);

        for (name, captures) in [
            ("credits-wrong-stage", wrong_stage),
            ("credits-wrong-column-scroll", wrong_column_scroll),
            ("credits-wrong-fg-y", wrong_fg_y),
            ("credits-wrong-word50", wrong_cram_word50),
            ("credits-non-increasing-tick", non_increasing_tick),
        ] {
            let case_dir = scratch.join(name);
            let receipt_dir = case_dir.join("receipt");
            let bevy_receipt = build_bevy_receipt(&receipt_dir, &pairs, &captures, valid_adapter());
            assert_bevy_case_rejected(
                &repo_root,
                &case_dir,
                name,
                &plan,
                &fake_oracle,
                &FakeBevyHostOpts::new(&png_fixtures)
                    .with_captures(&captures)
                    .with_bevy_receipt(&bevy_receipt),
            );
        }
    }
}

#[test]
fn bevy_receipt_tick_path_schema_and_rgb_digest_controls_fail_closed() {
    let fixture = EndingFixture::new("ending-bevy-neg-receipt-fields");
    let scratch = canonical_dir(&fixture.checkout.dir);
    let repo_root = canonical_dir(&fixture.checkout.source);
    let pairs = synthetic_staff_pairs();
    let plan = synthetic_staff_plan(&pairs);
    let base_captures = scene_bevy_captures(EndingScene::Staff, &pairs);
    let png_fixtures = write_oracle_and_capture_fixtures(&scratch, &pairs);
    let fake_oracle = setup_fake_oracle_copying(&scratch, &png_fixtures);

    let external_png = scratch.join("external-before.png");
    fs::write(&external_png, &pairs[0].png).expect("write external PNG");
    let png0_file_sha = sha256(&pairs[0].png);
    let png0_rgb_sha = rgb24_sha256(&pairs[0].png);
    assert_ne!(
        png0_file_sha, png0_rgb_sha,
        "PNG file digest and decoded RGB24 digest must differ"
    );

    let mut wrong_hex = png0_rgb_sha.clone();
    let replacement = if wrong_hex.starts_with('0') { '1' } else { '0' };
    wrong_hex.replace_range(0..1, &replacement.to_string());

    type CaptureMutation = Box<dyn Fn(&Path, &mut Value)>;
    let mutations: Vec<(&str, CaptureMutation)> = vec![
        (
            "wrong-tick",
            Box::new(|_, r| r["captures"][0]["tick"] = json!(99)),
        ),
        (
            "relative-shot-path",
            Box::new(|_, r| r["captures"][0]["shot"] = json!("before.png")),
        ),
        (
            "swapped-shot-paths",
            Box::new(|_, r| {
                let s0 = r["captures"][0]["shot"].clone();
                let s1 = r["captures"][1]["shot"].clone();
                r["captures"][0]["shot"] = s1;
                r["captures"][1]["shot"] = s0;
            }),
        ),
        (
            "external-shot-path",
            Box::new({
                let ext = external_png.to_string_lossy().into_owned();
                move |_, r| r["captures"][0]["shot"] = json!(ext)
            }),
        ),
        (
            "null-state-path",
            Box::new(|_, r| r["captures"][0]["state"] = Value::Null),
        ),
        (
            "missing-state-key",
            Box::new(|_, r| {
                r["captures"][0].as_object_mut().unwrap().remove("state");
            }),
        ),
        (
            "relative-state-path",
            Box::new(|_, r| r["captures"][0]["state"] = json!("captures.json")),
        ),
        (
            "wrong-state-path",
            Box::new(|dir, r| {
                r["captures"][0]["state"] = json!(dir.join("other.json").to_str().unwrap());
            }),
        ),
        (
            "wrong-backend",
            Box::new(|_, r| r["backend"] = json!("godot")),
        ),
        (
            "wrong-display-path",
            Box::new(|_, r| r["path"] = json!("strict_compose")),
        ),
        (
            "unknown-top-field",
            Box::new(|_, r| r["extra"] = json!(true)),
        ),
        (
            "unknown-adapter-field",
            Box::new(|_, r| r["adapter"]["extra"] = json!("nope")),
        ),
        (
            "unknown-capture-field",
            Box::new(|_, r| r["captures"][0]["extra"] = json!(1)),
        ),
        (
            "file-sha-instead-of-rgb24",
            Box::new(move |_, r| r["captures"][0]["rgb_sha256"] = json!(png0_file_sha)),
        ),
        (
            "uppercase-rgb24-sha",
            Box::new({
                let upper = png0_rgb_sha.to_ascii_uppercase();
                move |_, r| r["captures"][0]["rgb_sha256"] = json!(upper)
            }),
        ),
        (
            "wrong-rgb24-sha",
            Box::new(move |_, r| r["captures"][0]["rgb_sha256"] = json!(wrong_hex)),
        ),
        (
            "short-rgb24-sha",
            Box::new(|_, r| r["captures"][0]["rgb_sha256"] = json!("deadbeef")),
        ),
    ];

    for (name, mutate) in mutations {
        let case_dir = scratch.join(name);
        let receipt_dir = case_dir.join("receipt");
        let mut bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        mutate(&receipt_dir, &mut bevy_receipt);
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            name,
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_captures(&base_captures)
                .with_bevy_receipt(&bevy_receipt),
        );
    }
}

#[test]
fn bevy_receipt_count_readbacks_and_adapter_controls_fail_closed() {
    let fixture = EndingFixture::new("ending-bevy-neg-count-adapter");
    let scratch = canonical_dir(&fixture.checkout.dir);
    let repo_root = canonical_dir(&fixture.checkout.source);
    let pairs = synthetic_staff_pairs();
    let plan = synthetic_staff_plan(&pairs);
    let base_captures = scene_bevy_captures(EndingScene::Staff, &pairs);
    let png_fixtures = write_oracle_and_capture_fixtures(&scratch, &pairs);
    let fake_oracle = setup_fake_oracle_copying(&scratch, &png_fixtures);

    let count = pairs.len() as u64;
    type ReceiptMutation = Box<dyn Fn(&mut Value)>;
    let mutations: Vec<(&str, ReceiptMutation)> = vec![
        (
            "missing-capture-entry",
            Box::new(|r| {
                r["captures"].as_array_mut().unwrap().pop();
            }),
        ),
        (
            "missing-capture-and-decremented-readbacks",
            Box::new(move |r| {
                r["captures"].as_array_mut().unwrap().pop();
                r["readbacks"] = json!(count - 1);
            }),
        ),
        (
            "extra-capture-entry",
            Box::new(|r| {
                let extra = r["captures"][0].clone();
                r["captures"].as_array_mut().unwrap().push(extra);
            }),
        ),
        ("zero-readbacks", Box::new(|r| r["readbacks"] = json!(0))),
        (
            "low-readbacks",
            Box::new(move |r| r["readbacks"] = json!(count - 1)),
        ),
        (
            "high-readbacks",
            Box::new(move |r| r["readbacks"] = json!(count + 1)),
        ),
        (
            "non-vulkan-adapter",
            Box::new(|r| r["adapter"]["backend"] = json!("Gl")),
        ),
        (
            "non-cpu-adapter",
            Box::new(|r| r["adapter"]["device_type"] = json!("DiscreteGpu")),
        ),
        (
            "empty-adapter-name",
            Box::new(|r| r["adapter"]["name"] = json!("")),
        ),
        (
            "blank-adapter-name",
            Box::new(|r| r["adapter"]["name"] = json!("   ")),
        ),
        (
            "control-char-adapter-name",
            Box::new(|r| r["adapter"]["name"] = json!("llvmpipe\nfake")),
        ),
        (
            "control-char-adapter-driver",
            Box::new(|r| r["adapter"]["driver"] = json!("llvmpipe\u{0}bad")),
        ),
    ];

    for (name, mutate) in mutations {
        let case_dir = scratch.join(name);
        let receipt_dir = case_dir.join("receipt");
        let mut bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        mutate(&mut bevy_receipt);
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            name,
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_captures(&base_captures)
                .with_bevy_receipt(&bevy_receipt),
        );
    }
}

#[test]
fn bevy_missing_symlinked_preexisting_and_replaced_artifacts_fail_closed() {
    let fixture = EndingFixture::new("ending-bevy-neg-artifacts");
    let scratch = canonical_dir(&fixture.checkout.dir);
    let repo_root = canonical_dir(&fixture.checkout.source);
    let pairs = synthetic_staff_pairs();
    let plan = synthetic_staff_plan(&pairs);
    let base_captures = scene_bevy_captures(EndingScene::Staff, &pairs);
    let png_fixtures = write_oracle_and_capture_fixtures(&scratch, &pairs);
    let fake_oracle = setup_fake_oracle_copying(&scratch, &png_fixtures);

    // 1. Missing bevy.json.
    {
        let case_dir = scratch.join("missing-bevy-receipt");
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "missing-bevy-receipt",
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&png_fixtures).with_captures(&base_captures),
        );
    }

    // 2. Missing captures.json.
    {
        let case_dir = scratch.join("missing-captures");
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "missing-captures",
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&png_fixtures).with_bevy_receipt(&bevy_receipt),
        );
    }

    // 3. Missing capture PNG (fall.png).
    {
        let case_dir = scratch.join("missing-capture-png");
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "missing-capture-png",
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_captures(&base_captures)
                .with_bevy_receipt(&bevy_receipt)
                .with_extra("rm -f \"$out_dir/fall.png\"\n"),
        );
    }

    // 4. Truncated / malformed bevy.json and captures.json.
    {
        let case_dir = scratch.join("truncated-bevy-json");
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "truncated-bevy-json",
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_captures(&base_captures)
                .with_raw_bevy_receipt("{\"backend\": \"bevy\","),
        );

        let case_dir = scratch.join("malformed-captures-json");
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "malformed-captures-json",
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_raw_captures("not-json")
                .with_bevy_receipt(&bevy_receipt),
        );
    }

    // 5. Symlinked bevy.json, captures.json, before.png, and cleared.png (control capture).
    for (name, extra_body) in [
        (
            "symlink-bevy-json",
            "mv \"$receipt_out\" \"$out_dir/bevy.orig\" && ln -s bevy.orig \"$receipt_out\"\n",
        ),
        (
            "symlink-captures-json",
            "mv \"$out_dir/captures.json\" \"$out_dir/captures.orig\" && ln -s captures.orig \"$out_dir/captures.json\"\n",
        ),
        (
            "symlink-capture-png",
            "rm -f \"$out_dir/before.png\" && ln -s \"$out_dir/oracle/frame_42503.png\" \"$out_dir/before.png\"\n",
        ),
        (
            "symlink-control-png",
            "mv \"$out_dir/cleared.png\" \"$out_dir/cleared.orig\" && ln -s cleared.orig \"$out_dir/cleared.png\"\n",
        ),
    ] {
        let case_dir = scratch.join(name);
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            name,
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_captures(&base_captures)
                .with_bevy_receipt(&bevy_receipt)
                .with_extra(extra_body),
        );
    }

    // 6. Pre-existing before.png, captures.json, or bevy.json planted before Bevy runs
    // must be refused before launching the Bevy host.
    for artifact in ["before.png", "captures.json", "bevy.json"] {
        let case_dir = scratch.join(format!("preexisting-{}", artifact.replace('.', "-")));
        fs::create_dir_all(&case_dir).unwrap();
        let receipt_dir = case_dir.join("receipt");
        let planted_src = case_dir.join("planted");
        fs::write(&planted_src, &pairs[0].png).unwrap();

        let planting_oracle = setup_fake_oracle_copying(&case_dir, &png_fixtures);
        let mut script = fs::OpenOptions::new()
            .append(true)
            .open(&planting_oracle)
            .unwrap();
        writeln!(
            script,
            "cp {} {}",
            sh_single_quote(&planted_src.to_string_lossy()),
            sh_single_quote(&receipt_dir.join(artifact).to_string_lossy()),
        )
        .unwrap();

        let started_log = case_dir.join("host-started.log");
        let bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            &format!("preexisting-{artifact}"),
            &plan,
            &planting_oracle,
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_captures(&base_captures)
                .with_bevy_receipt(&bevy_receipt)
                .with_argv_log(&started_log),
        );
        assert!(
            !started_log.exists(),
            "Bevy host must not start when {artifact} already exists"
        );
    }

    // 7. Oracle frame tampered mid-run fails closed.
    {
        let case_dir = scratch.join("oracle-tampered");
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "oracle-tampered",
            &plan,
            &fake_oracle,
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_captures(&base_captures)
                .with_bevy_receipt(&bevy_receipt)
                .with_extra("printf 'tampered' > \"$out_dir/oracle/frame_42525.png\"\n"),
        );
    }

    // Compare the same files twice. Both helpers return the correct metric
    // including the nonzero control. Only the second edits an earlier shot.
    let control = psiv_compare::compare(
        &pairs[5].png,
        &pairs[1].png,
        Some(psiv_compare::Region {
            x: 24,
            y: 64,
            width: 256,
            height: 88,
        }),
    )
    .unwrap()
    .metric();
    assert_ne!(control, "0.000000");
    for mutate in [false, true] {
        let case_dir = scratch.join(format!("compare-mutates-{mutate}"));
        fs::create_dir_all(&case_dir).unwrap();
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        let fake_host = setup_fake_bevy_host(
            &case_dir,
            "fake-bevy",
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_captures(&base_captures)
                .with_bevy_receipt(&bevy_receipt),
        );
        let fake_cmp = case_dir.join("bin/fake-compare-mutate");
        let edit = if mutate {
            format!(
                "printf changed > {}",
                sh_single_quote(&receipt_dir.join("before.png").to_string_lossy())
            )
        } else {
            ":".into()
        };
        write_executable(
            &fake_cmp,
            &format!(
                r#"#!/bin/sh
set -eu
case "$*" in
   *cleared.png*frame_42525.png*|*frame_42525.png*cleared.png*)
       {edit}
       echo 'rmse={control}' ;;
   *) echo 'rmse=0.000000' ;;
esac
"#
            ),
        );
        let config = EndingRunConfig::for_bevy(&repo_root, &fake_host)
            .unwrap()
            .with_oracle_host(&fake_oracle)
            .with_inherited_env(fixture_env())
            .with_compare(CompareBackend::Command(fake_cmp));
        let result = run_ending_with_plan(
            &plan,
            &receipt_dir,
            collect_git_provenance(&repo_root),
            &config,
        );
        if mutate {
            assert_eq!(
                fs::read(receipt_dir.join("before.png")).unwrap(),
                b"changed"
            );
            assert!(matches!(result, Err(EndingError::Runtime(_))));
        } else {
            result.expect("the same external metrics with untouched evidence must pass");
        }
        assert_eq!(receipt_dir.join("receipt.json").exists(), !mutate);
    }

    // 9. Source input mutated mid-run fails closed (separate checkout to avoid dirtying others).
    {
        let input_fx = EndingFixture::new("ending-bevy-neg-input-drift");
        let input_scratch = canonical_dir(&input_fx.checkout.dir);
        let input_root = canonical_dir(&input_fx.checkout.source);
        let input_pngs = write_oracle_and_capture_fixtures(&input_scratch, &pairs);
        let input_oracle = setup_fake_oracle_copying(&input_scratch, &input_pngs);
        let case_dir = input_scratch.join("tape-mutated");
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt =
            build_bevy_receipt(&receipt_dir, &pairs, &base_captures, valid_adapter());
        let tape_path = input_root.join(plan.tape);
        let mutate_tape = format!(
            "printf 'replaced' > {}\n",
            sh_single_quote(&tape_path.to_string_lossy()),
        );
        assert_bevy_case_rejected(
            &input_root,
            &case_dir,
            "mid-run-tape-mutation",
            &plan,
            &input_oracle,
            &FakeBevyHostOpts::new(&input_pngs)
                .with_captures(&base_captures)
                .with_bevy_receipt(&bevy_receipt)
                .with_extra(&mutate_tape),
        );
    }
}

#[test]
fn bevy_failing_exit_timeout_inexact_rmse_and_wrong_phase_controls_fail_closed() {
    let fixture = EndingFixture::new("ending-bevy-neg-exit-rmse-phase");
    let scratch = canonical_dir(&fixture.checkout.dir);
    let repo_root = canonical_dir(&fixture.checkout.source);
    let staff_pairs = synthetic_staff_pairs();
    let staff_plan = synthetic_staff_plan(&staff_pairs);
    let staff_captures = scene_bevy_captures(EndingScene::Staff, &staff_pairs);
    let staff_fx = write_oracle_and_capture_fixtures(&scratch, &staff_pairs);
    let staff_oracle = setup_fake_oracle_copying(&scratch, &staff_fx);

    // 1. Non-zero Bevy host exit fails even when all PNGs, captures.json, and bevy.json are valid.
    {
        let case_dir = scratch.join("nonzero-exit");
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt =
            build_bevy_receipt(&receipt_dir, &staff_pairs, &staff_captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "nonzero-exit",
            &staff_plan,
            &staff_oracle,
            &FakeBevyHostOpts::new(&staff_fx)
                .with_captures(&staff_captures)
                .with_bevy_receipt(&bevy_receipt)
                .with_exit(7),
        );
    }

    // 2. Hung Bevy host hits native timeout and fails cleanly without receipt.json.
    {
        let case_dir = scratch.join("host-timeout");
        fs::create_dir_all(&case_dir).unwrap();
        let receipt_dir = case_dir.join("receipt");
        let fake_host = setup_fake_bevy_host(
            &case_dir,
            "fake-bevy-hang",
            &FakeBevyHostOpts::new(&staff_fx)
                .with_captures(&staff_captures)
                .with_bevy_receipt(&build_bevy_receipt(
                    &receipt_dir,
                    &staff_pairs,
                    &staff_captures,
                    valid_adapter(),
                ))
                .with_extra("trap '' TERM\nwhile true; do sleep 1; done\n"),
        );
        let config = EndingRunConfig::for_bevy(&repo_root, &fake_host)
            .unwrap()
            .with_oracle_host(&staff_oracle)
            .with_inherited_env(fixture_env())
            .with_native_timeout(Duration::from_secs(2))
            .with_timeout_grace(Duration::from_millis(150));
        let err = run_ending_with_plan(
            &staff_plan,
            &receipt_dir,
            collect_git_provenance(&repo_root),
            &config,
        )
        .expect_err("hung Bevy host must time out");
        assert!(receipt_dir.join("bevy.json").is_file());
        assert!(receipt_dir.join("captures.json").is_file());
        assert!(
            matches!(err, EndingError::Runtime(ref message) if message.contains("exit 124") && message.contains("timed out")),
            "{err:?}"
        );
        assert!(!receipt_dir.join("receipt.json").exists());
    }

    // 3. Inexact RMSE on staff: 1-bit pixel flip inside [24, 64, 256, 88] at (24, 64)
    // with faithfully updated RGB24 SHA-256 in bevy.json.
    {
        let case_dir = scratch.join("staff-inexact-rmse");
        let case_fx = write_oracle_and_capture_fixtures(&case_dir, &staff_pairs);
        let (flipped_png, flipped_rgb_sha) = flip_pixel_lsb(&staff_pairs[1].png, 24, 64);
        fs::write(case_fx.join("fall.png"), &flipped_png).expect("write flipped fall.png");
        let receipt_dir = case_dir.join("receipt");
        let mut bevy_receipt =
            build_bevy_receipt(&receipt_dir, &staff_pairs, &staff_captures, valid_adapter());
        bevy_receipt["captures"][1]["rgb_sha256"] = json!(flipped_rgb_sha);
        let (_err, out_dir) = assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "staff-inexact-rmse",
            &staff_plan,
            &staff_oracle,
            &FakeBevyHostOpts::new(&case_fx)
                .with_captures(&staff_captures)
                .with_bevy_receipt(&bevy_receipt),
        );
        assert!(out_dir.join("comparisons.json").is_file());
    }

    // 4. Deliberate wrong phase capture: dark.png gets before.png pixels (matching RGB24 SHA-256).
    {
        let case_dir = scratch.join("staff-wrong-phase-pixels");
        let case_fx = write_oracle_and_capture_fixtures(&case_dir, &staff_pairs);
        fs::write(case_fx.join("dark.png"), &staff_pairs[0].png).expect("write wrong phase PNG");
        let receipt_dir = case_dir.join("receipt");
        let mut bevy_receipt =
            build_bevy_receipt(&receipt_dir, &staff_pairs, &staff_captures, valid_adapter());
        bevy_receipt["captures"][2]["rgb_sha256"] = json!(rgb24_sha256(&staff_pairs[0].png));
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "staff-wrong-phase-pixels",
            &staff_plan,
            &staff_oracle,
            &FakeBevyHostOpts::new(&case_fx)
                .with_captures(&staff_captures)
                .with_bevy_receipt(&bevy_receipt),
        );
    }

    // 5. Staff deliberate wrong-phase negative control NOT rejected (cleared == fall frame 42525).
    {
        let case_dir = scratch.join("staff-control-zero-rmse");
        let mut pairs = synthetic_staff_pairs();
        pairs[1].png = pairs[5].png.clone();
        pairs[1].digest = pairs[5].digest.clone();
        let plan = synthetic_staff_plan(&pairs);
        let captures = scene_bevy_captures(EndingScene::Staff, &pairs);
        let case_fx = write_oracle_and_capture_fixtures(&case_dir, &pairs);
        let case_oracle = setup_fake_oracle_copying(&case_dir, &case_fx);
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt = build_bevy_receipt(&receipt_dir, &pairs, &captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "staff-control-zero-rmse",
            &plan,
            &case_oracle,
            &FakeBevyHostOpts::new(&case_fx)
                .with_captures(&captures)
                .with_bevy_receipt(&bevy_receipt),
        );
    }

    // 6. Credits inexact RMSE: 1-bit pixel flip at (0, 0) in full-screen [0, 0, 320, 224] region.
    {
        let case_dir = scratch.join("credits-inexact-rmse");
        let pairs = synthetic_credits_pairs();
        let plan = synthetic_credits_plan(&pairs);
        let captures = scene_bevy_captures(EndingScene::Credits, &pairs);
        let case_fx = write_oracle_and_capture_fixtures(&case_dir, &pairs);
        let case_oracle = setup_fake_oracle_copying(&case_dir, &case_fx);
        let (flipped_png, flipped_rgb_sha) = flip_pixel_lsb(&pairs[6].png, 0, 0);
        fs::write(case_fx.join("tone_rise.png"), &flipped_png)
            .expect("write flipped tone_rise.png");
        let receipt_dir = case_dir.join("receipt");
        let mut bevy_receipt = build_bevy_receipt(&receipt_dir, &pairs, &captures, valid_adapter());
        bevy_receipt["captures"][6]["rgb_sha256"] = json!(flipped_rgb_sha);
        let (_err, out_dir) = assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "credits-inexact-rmse",
            &plan,
            &case_oracle,
            &FakeBevyHostOpts::new(&case_fx)
                .with_captures(&captures)
                .with_bevy_receipt(&bevy_receipt),
        );
        assert!(out_dir.join("comparisons.json").is_file());
    }

    // 7. Credits deliberate wrong-phase negative control NOT rejected
    // (tone_rise frame 53230 made identical to tone_baseline).
    {
        let case_dir = scratch.join("credits-control-zero-rmse");
        let mut pairs = synthetic_credits_pairs();
        pairs[6].png = pairs[5].png.clone();
        pairs[6].digest = pairs[5].digest.clone();
        let plan = synthetic_credits_plan(&pairs);
        let captures = scene_bevy_captures(EndingScene::Credits, &pairs);
        let case_fx = write_oracle_and_capture_fixtures(&case_dir, &pairs);
        let case_oracle = setup_fake_oracle_copying(&case_dir, &case_fx);
        let receipt_dir = case_dir.join("receipt");
        let bevy_receipt = build_bevy_receipt(&receipt_dir, &pairs, &captures, valid_adapter());
        assert_bevy_case_rejected(
            &repo_root,
            &case_dir,
            "credits-control-zero-rmse",
            &plan,
            &case_oracle,
            &FakeBevyHostOpts::new(&case_fx)
                .with_captures(&captures)
                .with_bevy_receipt(&bevy_receipt),
        );
    }
}
