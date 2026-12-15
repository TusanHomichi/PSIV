//! Identity shared with the bootstrapper while a verifier can run from a
//! checkout, a separate build target or an explicitly packaged executable.

/// SHA-256 of each production build input, keyed by repository-relative path.
/// The calling checkout compares these with its own files before reuse.
#[must_use]
pub fn build_inputs() -> serde_json::Value {
    serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/identity.json")))
        .expect("build.rs writes a JSON map of source hashes")
}
