//! Cargo's JSON-lines protocol for the two outputs used by a capture.

pub const REPORT: &str = r#"
root=$(pwd -P)
printf '{"reason":"compiler-artifact","manifest_path":"%s/rust/psiv-native-verify/Cargo.toml","target":{"name":"psiv-native-verify"},"executable":"%s/rust/target/debug/psiv-native-verify"}\n' "$root" "$root"
printf '{"reason":"compiler-artifact","manifest_path":"%s/rust/psiv-godot/Cargo.toml","target":{"name":"psiv_godot"},"filenames":["%s/rust/target/debug/libpsiv_godot.so"]}\n' "$root" "$root"
printf '{"reason":"build-finished","success":true}\n'
"#;
