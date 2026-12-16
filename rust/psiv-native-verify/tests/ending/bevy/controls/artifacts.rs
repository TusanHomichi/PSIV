//! Missing, replaced and aliased host outputs and source inputs.
use super::*;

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
