use std::path::Path;
use std::process::{Command, Output};

use psiv_pack::png::encode_rgb;

pub fn run_cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_psiv-native-verify"))
        .args(args)
        .output()
        .expect("spawn psiv-native-verify")
}

pub fn solid_rgb_png(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 3);
    for _ in 0..(width as usize * height as usize) {
        pixels.extend_from_slice(&color);
    }
    encode_rgb(width, height, &pixels).expect("encode solid synthetic PNG")
}

pub fn write_rgb_png(path: &Path, width: u32, height: u32, pixels: &[u8]) {
    let bytes = encode_rgb(width, height, pixels).expect("encode synthetic PNG");
    std::fs::write(path, bytes).expect("write synthetic PNG");
}
