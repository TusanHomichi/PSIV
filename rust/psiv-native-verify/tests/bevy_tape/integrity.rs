//! Evidence not implied by a well-formed host report.
use super::{
    BevyTapeFixture, HostBehavior, assert_failed_evidence_receipt, read_receipt, write_executable,
};
use std::fs;

#[test]
fn the_host_cannot_publish_its_own_passing_verdict() {
    let fx = BevyTapeFixture::new("bevy-tape-false-verdict");
    let host = fx.checkout.dir.join("forge");
    write_executable(
        &host,
        r#"#!/bin/sh
set -eu
printf '%s\n' '{"backend":"bevy","pass":true}' > "$4/../receipt.json"
exit 1
"#,
    );
    let (result, out) = fx.run_bevy("out", &host, &[], &[]);
    let receipt = assert_failed_evidence_receipt(&result, &out, "planted verdict");
    assert_eq!(receipt["host_exit"], 1);
    assert!(
        receipt["evidence_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e.as_str().unwrap().contains("receipt"))
    );
}

#[test]
fn mode_changes_cannot_preserve_a_planted_passing_verdict() {
    use std::os::unix::fs::PermissionsExt;
    let fx = BevyTapeFixture::new("bevy-tape-mode-forgery");
    let host = fx.checkout.dir.join("forge-mode");
    write_executable(
        &host,
        r#"#!/bin/sh
set -eu
printf '%s\n' '{"pass":true}' > "$4/../receipt.json"
chmod 0755 "$4/.."
exit 1
"#,
    );
    let (result, out) = fx.run_bevy("out", &host, &[], &[]);
    let receipt = assert_failed_evidence_receipt(&result, &out, "planted verdict and mode change");
    assert_eq!(receipt["host_exit"], 1);
    assert_eq!(
        fs::metadata(&out).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(read_receipt(&out.join("untrusted-0"))["pass"], true);
}

#[test]
fn duplicate_state_fields_cannot_relabel_an_observation() {
    let fx = BevyTapeFixture::new("bevy-tape-state-conflict");
    let args = ["--observations", fx.observations_file.to_str().unwrap()];
    let (baseline, _) = fx.write_host("baseline", &HostBehavior::default());
    let (result, valid) = fx.run_bevy("valid", &baseline, &args, &[]);
    assert!(result.status.success(), "{result:?}");
    let report = fs::read_to_string(valid.join("native/native.json")).unwrap();
    let prefix = r#""state": {"#;
    assert!(report.contains(prefix));
    for (name, extra) in [
        ("direct", r#""map":65535,"#),
        ("nested", r#""motion":{"x":1,"x":2},"#),
    ] {
        let raw_report = report.replacen(prefix, &format!("{prefix}{extra}"), 1);
        let (host, _) = fx.write_host(
            name,
            &HostBehavior {
                raw_report: Some(raw_report),
                ..Default::default()
            },
        );
        let (result, out) = fx.run_bevy(name, &host, &args, &[]);
        let receipt = assert_failed_evidence_receipt(&result, &out, name);
        assert!(
            receipt["evidence_errors"]
                .to_string()
                .to_lowercase()
                .contains("duplicate"),
            "{receipt}"
        );
    }
}

#[test]
fn live_saves_must_be_accounted_for_even_without_an_expected_save() {
    let fx = BevyTapeFixture::new("bevy-tape-hidden-save");
    let (host, _) = fx.write_host(
        "unacknowledged",
        &HostBehavior {
            camp_save_acks: Some([0, 0, 0]),
            write_live_slot: Some(b"unacknowledged".to_vec()),
            ..Default::default()
        },
    );
    let (result, out) = fx.run_bevy("out", &host, &[], &[]);
    assert_failed_evidence_receipt(&result, &out, "slot without acknowledgement");
}

#[test]
fn a_save_in_another_slot_also_needs_a_matching_file() {
    let fx = BevyTapeFixture::new("bevy-tape-slot-two");
    for present in [false, true] {
        let run = if present { "matched" } else { "missing" };
        let (host, _) = fx.write_host(
            run,
            &HostBehavior {
                camp_save_acks: Some([0, 1, 0]),
                mutate_paths: if present {
                    vec![fx.checkout.dir.join(run).join("saves/slot_2.sram")]
                } else {
                    vec![]
                },
                ..Default::default()
            },
        );
        let (result, out) = fx.run_bevy(run, &host, &[], &[]);
        if present {
            assert_eq!(result.status.code(), Some(0), "{result:?}");
            assert!(
                read_receipt(&out)["evidence"]["files"]["saves/slot_2.sram"]["sha256"].is_string()
            );
        } else {
            assert_failed_evidence_receipt(&result, &out, "acknowledged missing slot");
        }
    }
}

#[test]
fn save_files_outside_the_three_slots_are_unexpected() {
    let fx = BevyTapeFixture::new("bevy-tape-unknown-save");
    let (host, _) = fx.write_host(
        "unexpected",
        &HostBehavior {
            mutate_paths: vec![fx.checkout.dir.join("out/saves/slot_1.sram.tmp")],
            ..Default::default()
        },
    );
    let (result, out) = fx.run_bevy("out", &host, &[], &[]);
    assert_failed_evidence_receipt(&result, &out, "unrecognized save");
}

#[test]
fn source_identity_excludes_only_our_fresh_output_inside_the_checkout() {
    let fx = BevyTapeFixture::new("bevy-tape-source");
    for changed in [false, true] {
        let label = if changed { "other-change" } else { "normal" };
        let dest = fx.checkout.source.join(label);
        let (host, _) = fx.write_host(
            label,
            &HostBehavior {
                mutate_paths: if changed {
                    vec![fx.checkout.source.join("other-change-extra")]
                } else {
                    vec![]
                },
                ..Default::default()
            },
        );
        let output = fx
            .base_command()
            .current_dir(&fx.checkout.source)
            .arg("--out")
            .arg(format!("./{label}"))
            .arg("--bevy-host")
            .arg(&host)
            .arg("--pack")
            .arg(&fx.pack)
            .arg("--tape")
            .arg(&fx.tape)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(i32::from(changed)), "{output:?}");
        assert_eq!(read_receipt(&dest)["pass"], !changed);
    }
}

#[test]
fn duplicate_capture_keys_cannot_downgrade_rendered_observations() {
    let fx = BevyTapeFixture::new("bevy-tape-duplicate");
    let (host, record) = fx.write_host("bad", &HostBehavior::default());
    fs::write(
        &fx.observations_file,
        r#"[{"frame":1,"label":"shot","capture":true,"capture":false}]"#,
    )
    .unwrap();
    let (result, out) = fx.run_bevy(
        "out",
        &host,
        &["--observations", fx.observations_file.to_str().unwrap()],
        &[],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(!record.exists() && !out.exists() && !fx.lock_file.exists());
}
