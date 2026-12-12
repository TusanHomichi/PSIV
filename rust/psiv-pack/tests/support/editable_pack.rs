//! Scratch packs for CLI tests that edit or deliberately break a pack.

use std::fs::{self, File};
use std::path::Path;

/// Copy the bytes into new files. The shared input cache is read-only and
/// `fs::copy` would carry its permissions into the editable copy.
pub fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dst = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &dst);
        } else {
            let mut input = File::open(entry.path()).unwrap();
            let mut output = File::create_new(dst).unwrap();
            std::io::copy(&mut input, &mut output).unwrap();
        }
    }
}
