//! Cargo's JSON-lines protocol for the two outputs used by a capture.

/// Keep the writable descriptor in a separate process. A parallel test can
/// otherwise fork during a large copy and keep the new executable busy until
/// its own exec closes the inherited descriptor (Linux ETXTBSY).
#[cfg(target_os = "linux")]
pub fn copy_verifier(dest: &std::path::Path) {
    std::fs::create_dir_all(dest.parent().unwrap()).expect("create isolated bin dir");
    let status = std::process::Command::new("cp")
        .arg(env!("CARGO_BIN_EXE_psiv-native-verify"))
        .arg(dest)
        .status()
        .expect("copy verifier");
    assert!(status.success(), "copy verifier exited with {status}");
}

pub const REPORT: &str = r#"
root=$(pwd -P)
printf '{"reason":"compiler-artifact","manifest_path":"%s","target":{"name":"psiv-native-verify"},"executable":"%s"}\n' "$root"/rust/psiv-native-verify/Cargo.toml "$root"/rust/target/debug/psiv-native-verify
printf '{"reason":"compiler-artifact","manifest_path":"%s","target":{"name":"psiv_godot"},"filenames":["%s"]}\n' "$root"/rust/psiv-godot/Cargo.toml "$root"/rust/target/debug/libpsiv_godot.so
printf '{"reason":"build-finished","success":true}\n'
"#;
