//! Cargo's JSON-lines protocol for the two outputs used by a capture.

pub const REPORT: &str = r#"
root=$(pwd -P)
printf '{"reason":"compiler-artifact","manifest_path":"%s","target":{"name":"psiv-native-verify"},"executable":"%s"}\n' "$root"/rust/psiv-native-verify/Cargo.toml "$root"/rust/target/debug/psiv-native-verify
printf '{"reason":"compiler-artifact","manifest_path":"%s","target":{"name":"psiv_godot"},"filenames":["%s"]}\n' "$root"/rust/psiv-godot/Cargo.toml "$root"/rust/target/debug/libpsiv_godot.so
printf '{"reason":"build-finished","success":true}\n'
"#;
