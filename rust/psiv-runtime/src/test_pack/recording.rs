//! Build input-only copies for isolated, fresh-process observations.

use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use crate::Runtime;
use psiv_core::{CharId, GameState, RETAIL_SLOT_FILE_BYTES, RetailSlot};

/// Local tests without a campaign save use the same four characters.
pub(crate) fn tonoe_party(
    runtime: Option<Runtime>,
    source_key: &str,
    output_key: &str,
) -> Option<(Runtime, Option<PathBuf>)> {
    let source = std::env::var_os(source_key).map(PathBuf::from);
    let output = std::env::var_os(output_key).map(PathBuf::from);
    assert_eq!(
        source.is_some(),
        output.is_some(),
        "pair {source_key} and {output_key}"
    );
    let Some(mut rt) = runtime else {
        assert!(output.is_none(), "fixture export needs a runtime pack");
        return None;
    };
    let party = [CharId(1), CharId(0), CharId(2), CharId(4)];
    if let Some(path) = source {
        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.is_file(), "expected an ordinary campaign save");
        assert_eq!(meta.len(), RETAIL_SLOT_FILE_BYTES as u64);
        let mut bytes = [0; RETAIL_SLOT_FILE_BYTES];
        fs::File::open(&path)
            .unwrap()
            .read_exact(&mut bytes)
            .unwrap();
        let save = RetailSlot::from_bytes(&bytes, 0).unwrap().decode().unwrap();
        rt.game = GameState::from_snapshot(&save.snapshot);
        assert_eq!(rt.game.party_members(), party);
    } else {
        rt.game.set_party([
            Some(party[0]),
            Some(party[1]),
            Some(party[2]),
            Some(party[3]),
            None,
        ]);
    }
    rt.resize_party();
    Some((rt, output))
}

pub(crate) fn write_seed(dir: &Path, bytes: &[u8]) {
    fs::create_dir(dir).unwrap();
    let tmp = dir.join(".slot_1.sram.tmp");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .unwrap();
    file.write_all(bytes).unwrap();
    file.sync_all().unwrap();
    drop(file);
    fs::rename(&tmp, dir.join("slot_1.sram")).unwrap();
}
