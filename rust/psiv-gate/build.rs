//! A native `build.target` in Cargo configuration adds a target directory
//! even without `CARGO_BUILD_TARGET`. Cache probes cannot invoke Cargo.
#![forbid(unsafe_code)]

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").expect("Cargo provides the target triple");
    println!("cargo::rustc-env=PSIV_GATE_TARGET={target}");
}
