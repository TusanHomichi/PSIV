//! Record production input digests at build time. The verifier can prove
//! freshness to an offline caller without embedding workspace source text.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::{env, fs};

fn main() {
    let root = PathBuf::from("../..");
    let mut inputs = BTreeMap::new();
    for name in include_str!("build-inputs.txt").lines() {
        assert!(
            name.split('/').all(|part| !matches!(part, "" | "." | ".."))
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_/.".contains(&b)),
            "invalid build input: {name:?}"
        );
        assert!(
            inputs.last_key_value().is_none_or(|(&last, _)| last < name),
            "build inputs must be unique and sorted: {name}"
        );
        let path = root.join(name);
        println!("cargo::rerun-if-changed={}", path.display());
        let bytes = fs::read(&path).unwrap_or_else(|error| panic!("cannot read {name}: {error}"));
        inputs.insert(name, kit_oracle::sha256(&bytes));
    }
    assert!(inputs.contains_key("rust/psiv-native-verify/build-inputs.txt"));
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo build directory"));
    fs::write(
        out.join("identity.json"),
        serde_json::to_vec(&inputs).unwrap(),
    )
    .expect("write native verifier build identity");
}
