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
