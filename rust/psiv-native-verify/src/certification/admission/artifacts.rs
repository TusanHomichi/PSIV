//! Expected Cargo products for a native extension build.

use std::fs::File;
use std::path::{Path, PathBuf};

use psiv_gate::cargo_artifacts::{self, Product};

use crate::run_root::{BuildProfile, library_path};

pub(crate) fn verifier_path(root: &Path) -> PathBuf {
    root.join("rust/target/debug/psiv-native-verify")
        .with_extension(std::env::consts::EXE_EXTENSION)
}

pub(super) fn verify(report: File, root: &Path, packages: &[&str]) -> Result<(), String> {
    let mut products = Vec::new();
    if packages.contains(&"psiv-native-verify") {
        products.push(Product::binary("psiv-native-verify", verifier_path(root)));
    }
    if packages.contains(&"psiv-godot") {
        products.push(Product::library(
            "psiv-godot",
            "psiv_godot",
            library_path(root, BuildProfile::Debug),
        ));
    }
    cargo_artifacts::verify(report, root, &products)
}

pub(super) fn verify_bevy_capture(
    report: File,
    root: &Path,
    expected_host: &Path,
) -> Result<(), String> {
    cargo_artifacts::verify(
        report,
        root,
        &[Product::binary_from_manifest(
            "psiv-bevy-preview",
            super::super::bevy::BEVY_CAPTURE_BINARY,
            root.join("bevy/Cargo.toml"),
            expected_host.to_path_buf(),
        )],
    )
}
