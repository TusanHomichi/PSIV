//! Tiny native probe built in scratch by the fake compiler. The ID is
//! baked into the executable so the staged rename carries its identity.
#![forbid(unsafe_code)]

#[cfg(test)]
pub(super) fn source() -> std::path::PathBuf {
    super::source("program.rs")
}

#[cfg(test)]
pub(super) fn compile(path: &std::path::Path, id: &str) {
    let status = super::rustc(&source(), path)
        .env("SYNTHETIC_HOST_ID", id)
        .status()
        .expect("compile a synthetic host");
    assert!(status.success());
}

#[cfg(not(test))]
fn main() {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().map(String::as_str) == Some("--build-id") {
        println!("{}", env!("SYNTHETIC_HOST_ID"));
        return;
    }
    for arg in args {
        println!("ARG={arg}");
    }
}
