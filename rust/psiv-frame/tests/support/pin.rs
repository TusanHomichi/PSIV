//! Independent digest checks for local captures and their decoded RGB24 pixels.

use std::path::PathBuf;

use kit_oracle::FrameReceipt;
use psiv_compare::{Rgb, read_rgb};
use psiv_frame::{HEIGHT, WIDTH};

/// Root directory for local oracle captures: `PSIV_ORACLE_ROOT` when set and
/// non-empty, else the repository root.
fn oracle_root() -> PathBuf {
    std::env::var_os("PSIV_ORACLE_ROOT")
        .filter(|value| !value.is_empty())
        .map_or_else(psiv_testkit::repo_root, PathBuf::from)
}

/// `path`'s bytes when they are the pinned ones; `None` (a skip) when this
/// checkout has no such file. Any other read failure, or other bytes, fail.
pub fn pinned(path: &str, sha256: &str) -> Option<Vec<u8>> {
    let bytes = match std::fs::read(oracle_root().join(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("{path} not present; skipping");
            return None;
        }
        Err(error) => panic!("cannot read {path}: {error}"),
    };
    let digest = kit_oracle::sha256(&bytes);
    assert_eq!(digest, sha256, "{path} is not the pinned file");
    Some(bytes)
}

/// Verify the raw RGB24 bytes as well as the encoded capture file.
pub fn verified(bytes: &[u8], frame: u64, digest: &str) -> (Rgb, FrameReceipt) {
    let pin = FrameReceipt::from_digest(frame, WIDTH, HEIGHT, digest.into()).unwrap();
    let oracle = read_rgb(bytes).expect("the oracle frame decodes");
    oracle
        .verify_frame(frame, &pin)
        .expect("the full RGB frame matches");
    (oracle, pin)
}
