//! Attach independently captured party RAM, never reconstruct it from recipes.
//!
//! Direct port of `oracle/fixture/player_state.py`.

use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::assembly::Fixture;
use super::errors::FixtureError;
use crate::text_decode::decode_name;

fn be_int(bytes: &[u8]) -> i64 {
    bytes.iter().fold(0i64, |acc, &b| (acc << 8) | i64::from(b))
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Verify and attach a 65,536-byte stock-host start RAM dump to `fixture`.
pub fn attach_start_ram(
    fixture: &mut Fixture,
    path: &Path,
    expected: Option<&str>,
) -> Result<(), FixtureError> {
    let raw =
        fs::read(path).map_err(|err| FixtureError(format!("reading {}: {err}", path.display())))?;
    let digest = sha256_bytes(&raw);
    match expected {
        Some(exp) if !exp.is_empty() && exp == digest => {}
        _ => {
            return Err(FixtureError(
                "stock-host start RAM hash mismatch or missing expected hash".to_owned(),
            ));
        }
    }
    if raw.len() != 65_536 {
        return Err(FixtureError(
            "stock-host start RAM must contain 65536 bytes".to_owned(),
        ));
    }
    // Character_Stats $F500, $80-byte records; current party $F40A.
    for member in &mut fixture.party {
        let character = usize::from(raw[0xF40A + usize::from(member.id) - 1]);
        if character > 10 {
            return Err(FixtureError(format!(
                "no character in fighter slot {}",
                member.id
            )));
        }
        let start = 0xF500 + character * 0x80;
        let record = &raw[start..start + 0x80];
        let checks: &[(&str, usize, usize, i64)] = &[
            ("level", 8, 2, member.level),
            ("hp", 14, 2, member.hp),
            ("max_hp", 16, 2, member.max_hp),
            ("tp", 18, 2, member.tp),
            ("max_tp", 20, 2, member.max_tp),
            ("status", 22, 1, member.status),
            ("strength", 26, 1, member.strength),
            ("mental", 29, 1, member.mental),
            ("agility", 32, 1, member.agility),
            ("dexterity", 35, 1, member.dexterity),
            ("attack", 36, 2, member.attack),
            ("defence", 40, 2, member.defence),
        ];
        for &(name, offset, width, expected_val) in checks {
            let observed = be_int(&record[offset..offset + width]);
            if observed != expected_val {
                return Err(FixtureError(format!(
                    "start RAM fighter {} {name}: {observed} != CSV {expected_val}",
                    member.id
                )));
            }
        }
        let name_bytes = record[..6].split(|&b| b == 0xFE).next().unwrap_or(&[]);
        let name = decode_name(name_bytes)
            .map_err(|err| FixtureError(err.to_string()))?
            .to_uppercase();
        member.character_id = Some(character as i64);
        member.name = name;
        member.record = Some(record.to_vec());
    }
    fixture.provenance.start_ram_sha256 = Some(digest);
    fixture.provenance.start_ram_frame = Some(fixture.provenance.start_frame);
    Ok(())
}
