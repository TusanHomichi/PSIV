//! Record production input digests at build time. The verifier can prove
//! freshness to an offline caller without embedding workspace source text.
#![forbid(unsafe_code)]

#[path = "../psiv-gate/src/helpers/manifest.rs"]
mod manifest;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::{env, fs};

fn main() {
    let root = PathBuf::from("../..");
    let mut inputs = BTreeMap::new();
    for name in manifest::parse(include_str!("build-inputs.txt")).expect("verifier build inputs") {
        let path = root.join(name);
        println!("cargo::rerun-if-changed={}", path.display());
        let bytes = fs::read(&path).unwrap_or_else(|error| panic!("cannot read {name}: {error}"));
        inputs.insert(name, kit_oracle::sha256(&bytes));
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo build directory"));
    fs::write(
        out.join("identity.json"),
        serde_json::to_vec(&inputs).unwrap(),
    )
    .expect("write native verifier build identity");
}
