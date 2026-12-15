//! Tests for `pins_from_sums`, `pin`, and `pin_with_fetcher` with injected
//! manifest text and zero network access.

use std::fs;

use psiv_native_verify::godot::{
    DownloadKind, GodotError, GodotVersion, is_sha512, pin, pin_with_fetcher, pins_from_sums,
    sums_url,
};
use serde_json::{Value, json};

use crate::helpers::FakeGodotFixture;

fn sample_sums(version: &GodotVersion) -> (String, String, String) {
    let editor = DownloadKind::Editor.file_name(version);
    let templates = DownloadKind::Templates.file_name(version);
    let mono = editor.replace("linux.x86_64", "mono_linux_x86_64");
    let sums = format!(
        "{a}  {editor}\n{b}  {mono}\n{c} *{templates}\n",
        a = "a".repeat(128),
        b = "b".repeat(128),
        c = "c".repeat(128),
    );
    (editor, templates, sums)
}

#[test]
fn pins_from_sums_and_pin_write_expected_json_and_replace_old_versions() {
    let fixture = FakeGodotFixture::new("godot-pin-ok");
    let version = GodotVersion::parse("9.9.9").expect("parse test version");
    let (editor, templates, sums) = sample_sums(&version);

    let pins_path = fixture.dir.join("pins.json");
    fs::write(&pins_path, "{\"1.0\": {}}\n").expect("seed old pins");

    let mut asked = Vec::new();
    let written = pin_with_fetcher(&version, &pins_path, |url| {
        asked.push(url.to_owned());
        Ok(sums.clone())
    })
    .expect("pin with injected fetcher");

    assert_eq!(asked, vec![sums_url(&version)]);
    assert_eq!(
        asked[0],
        "https://github.com/godotengine/godot/releases/download/9.9.9-stable/SHA512-SUMS.txt"
    );
    assert_eq!(written.editor.file, editor);
    assert_eq!(written.editor.sha512, "a".repeat(128));
    assert_eq!(written.templates.file, templates);
    assert_eq!(written.templates.sha512, "c".repeat(128));

    let raw = fs::read_to_string(&pins_path).expect("read pins.json");
    assert!(raw.ends_with('\n'), "pins file must end with a newline");
    assert_eq!(raw, written.to_pins_json().expect("render pins json"));

    // Verify exact key ordering (`editor` before `templates`, `file` before `sha512`).
    let editor_pos = raw.find("\"editor\"").expect("editor key");
    let templates_pos = raw.find("\"templates\"").expect("templates key");
    assert!(editor_pos < templates_pos);
    let file_pos = raw.find("\"file\"").expect("file key");
    let sha_pos = raw.find("\"sha512\"").expect("sha512 key");
    assert!(file_pos < sha_pos);

    let parsed: Value = serde_json::from_str(&raw).expect("parse pins.json");
    assert_eq!(
        parsed,
        json!({
            "9.9.9": {
                "editor": { "file": editor, "sha512": "a".repeat(128) },
                "templates": { "file": templates, "sha512": "c".repeat(128) }
            }
        })
    );
}

#[test]
fn pin_accepts_supplied_text_directly() {
    let fixture = FakeGodotFixture::new("godot-pin-direct");
    let version = GodotVersion::parse("9.9.9").expect("parse test version");
    let (_, _, sums) = sample_sums(&version);
    let pins_path = fixture.dir.join("direct-pins.json");

    let pins = pin(&version, &pins_path, &sums).expect("pin from supplied sums");
    assert_eq!(
        fs::read_to_string(&pins_path).expect("read direct pins"),
        pins.to_pins_json().expect("render pins")
    );
}

#[test]
fn negative_control_missing_or_malformed_sums_pin_nothing() {
    let fixture = FakeGodotFixture::new("godot-pin-bad");
    let version = GodotVersion::parse("9.9.9").expect("parse test version");
    let (editor, templates, sums) = sample_sums(&version);

    let cases = [
        sums.replace(&templates, &format!("{templates}.old")),
        sums.replace(&editor, &format!("{editor}.old")),
        sums.replace(&"a".repeat(128), &"a".repeat(127)),
        sums.replace(&"a".repeat(128), &"a".repeat(129)),
        sums.replace(&"a".repeat(128), &"A".repeat(128)),
        sums.replace(&"a".repeat(128), &format!("g{}", "a".repeat(127))),
        format!(
            "{}  {editor}  extra\n{}  {templates}\n",
            "a".repeat(128),
            "c".repeat(128)
        ),
        String::new(),
    ];
    for bad in cases {
        let err = pins_from_sums(&version, &bad).expect_err("bad sums must fail");
        assert!(
            err.message().contains("lists no SHA-512 for"),
            "unexpected error for bad sums: {err}"
        );
    }

    assert!(is_sha512(&"0123456789abcdef".repeat(8)));
    assert!(!is_sha512(&"0123456789ABCDEF".repeat(8)));
    assert!(!is_sha512(&"a".repeat(127)));

    // A failing pin must leave any existing pins file untouched.
    let pins_path = fixture.dir.join("existing.json");
    let original = "{\"1.0\": {}}\n";
    fs::write(&pins_path, original).expect("write existing pins");
    let err = pin(&version, &pins_path, "").expect_err("empty sums must fail");
    assert!(err.message().contains("lists no SHA-512 for"));
    assert_eq!(
        fs::read_to_string(&pins_path).expect("read unchanged"),
        original
    );

    // A failing fetcher propagates its error and touches nothing.
    let err = pin_with_fetcher(&version, &pins_path, |_| {
        Err(GodotError::new("injected fetch failure"))
    })
    .expect_err("failing fetcher must fail");
    assert_eq!(err.message(), "injected fetch failure");
    assert_eq!(
        fs::read_to_string(&pins_path).expect("read unchanged"),
        original
    );

    // Unwritable destination path reports `cannot write`.
    let dir_target = fixture.dir.join("is-a-directory");
    fs::create_dir(&dir_target).expect("create dir target");
    let err = pin(&version, &dir_target, &sums).expect_err("writing to directory must fail");
    assert!(
        err.message().contains("cannot write"),
        "unexpected write error: {err}"
    );
}

#[cfg(unix)]
#[test]
fn pin_does_not_follow_links_or_mutate_a_second_name_for_the_old_file() {
    use std::os::unix::fs::symlink;
    let fixture = FakeGodotFixture::new("godot-pin-links");
    let version = GodotVersion::parse("9.9.9").unwrap();
    let (_, _, sums) = sample_sums(&version);
    let victim = fixture.dir.join("unrelated.json");
    let pins = fixture.dir.join("pins.json");
    fs::write(&victim, b"preserve").unwrap();
    symlink(&victim, &pins).unwrap();
    assert!(pin(&version, &pins, &sums).is_err());
    assert!(pins.is_symlink());
    assert_eq!(fs::read(&victim).unwrap(), b"preserve");
    fs::remove_file(&pins).unwrap();
    fs::hard_link(&victim, &pins).unwrap();
    let written = pin(&version, &pins, &sums).unwrap();
    assert_eq!(fs::read(&victim).unwrap(), b"preserve");
    assert_eq!(
        fs::read_to_string(pins).unwrap(),
        written.to_pins_json().unwrap()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn cancelled_pin_leaves_previous_manifest_intact() {
    const CHILD: &str = "PSIV_TEST_PIN_STOPPED";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "pins::cancelled_pin_leaves_previous_manifest_intact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        return;
    }
    let fixture = FakeGodotFixture::new("godot-pin-stop");
    let version = GodotVersion::parse("9.9.9").unwrap();
    let (_, _, sums) = sample_sums(&version);
    let path = fixture.dir.join("pinned.json");
    fs::write(&path, "original").unwrap();
    psiv_gate::supervise::install().unwrap();
    // Deliver on this thread. A process-directed signal can still be queued
    // on the harness thread when the test reaches the publication check.
    signal_hook::low_level::raise(signal_hook::consts::SIGTERM).unwrap();
    assert_eq!(psiv_gate::supervise::stopped().unwrap(), Some(15));
    let result = pin(&version, &path, &sums);
    assert_eq!(fs::read_to_string(&path).unwrap(), "original");
    assert!(result.is_err());
}
