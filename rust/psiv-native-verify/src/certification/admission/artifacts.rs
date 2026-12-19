//! Expected Cargo products for a Bevy capture/replay host build.

use std::fs::File;
use std::path::Path;

use psiv_gate::cargo_artifacts::{self, Product};

pub(super) fn verify_bevy_bin(
    report: File,
    root: &Path,
    bin_name: &'static str,
    expected_host: &Path,
) -> Result<(), String> {
    cargo_artifacts::verify(
        report,
        root,
        &[Product::binary_from_manifest(
            "psiv-bevy-preview",
            bin_name,
            root.join("bevy/Cargo.toml"),
            expected_host.to_path_buf(),
        )],
    )
}
