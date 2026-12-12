//! Only the enemies named by the #214 receipts should reach the flash-only
//! branch of `EnemySprite::begin_attack` (rust/psiv-godot/src/battle/attack.rs).
//! Check the three assembled pack files together. The native companion,
//! tools/verify_native_flash_attack.py, checks tint and node cleanup (#92).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use psiv_data::{
    EnemyAnimation, EnemyAnimationFrameSequence, EnemyAnimationsFile, EnemyArtEntry, EnemyArtFile,
    EnemyAttackArtEntry, EnemyAttackArtFile, EnemyAttackFrame, MANIFEST_NAME,
};
use serde::Deserialize;

fn read<T: serde::de::DeserializeOwned>(root: &Path, file: &str) -> T {
    let bytes = fs::read(root.join(file)).unwrap_or_else(|error| panic!("{file}: {error}"));
    serde_json::from_slice(&bytes).unwrap_or_else(|error| panic!("{file}: {error}"))
}

fn receipt_enemy_ids() -> BTreeSet<u16> {
    #[derive(Deserialize)]
    struct Receipts {
        receipts: Vec<Receipt>,
    }
    #[derive(Deserialize)]
    struct Receipt {
        enemy_ids: Vec<u16>,
    }

    let file: Receipts = read(
        &psiv_testkit::repo_root(),
        "oracle/fixtures/battle_animation_remainder.json",
    );
    file.receipts
        .into_iter()
        .flat_map(|r| r.enemy_ids)
        .collect()
}

struct Pack {
    animations: Vec<EnemyAnimation>,
    attacks: Vec<EnemyAttackArtEntry>,
    bodies: Vec<EnemyArtEntry>,
}

impl Pack {
    fn load(root: &Path) -> Self {
        Self {
            animations: read::<EnemyAnimationsFile>(root, "battle/enemy_animations.json")
                .animations,
            attacks: read::<EnemyAttackArtFile>(root, "battle/art/enemy_attacks.json").enemies,
            bodies: read::<EnemyArtFile>(root, "battle/art/enemies.json").enemies,
        }
    }

    fn flash_only(&self) -> Vec<(u16, &str)> {
        let attacks: BTreeMap<_, _> = self.attacks.iter().map(|a| (a.id, a)).collect();
        let bodies: BTreeSet<_> = self.bodies.iter().map(|body| body.id).collect();
        let mut found = Vec::new();
        for animation in &self.animations {
            let id = animation.enemy_id;
            let Some(sequence) = &animation.frame_sequence else {
                continue;
            };
            if !animation.flash_timing_proven || sequence.total_frames == 0 || !bodies.contains(&id)
            {
                continue;
            }
            if animation.sprite_sheet_proven
                && attacks
                    .get(&id)
                    .is_some_and(|art| matches_timing(art, sequence))
            {
                continue;
            }
            found.push((id, animation.symbol.as_str()));
        }
        found
    }
}

fn matches_timing(art: &EnemyAttackArtEntry, sequence: &EnemyAnimationFrameSequence) -> bool {
    let count = usize::from(sequence.frame_count);
    let durations = &sequence.frame_durations;
    art.status == "exact"
        && count > 0
        && art.frames.len() == count
        && if durations.is_empty() {
            sequence.frame_duration > 0
        } else {
            durations.len() == count && !durations.contains(&0)
        }
}

fn problems(found: &[(u16, &str)], expected: &BTreeSet<u16>) -> Vec<String> {
    let mut missing = expected.clone();
    let mut problems = Vec::new();
    for &(id, symbol) in found {
        if !expected.contains(&id) {
            problems.push(format!("unexpected flash-only ({id}, '{symbol}')"));
        }
        missing.remove(&id);
    }
    for id in missing {
        problems.push(format!("expected flash-only id {id} has sheet art"));
    }
    problems
}

#[test]
fn only_receipt_enemies_take_the_flash_only_branch() {
    let expected = receipt_enemy_ids();
    assert_eq!(expected.len(), 32);
    // A clean checkout has no pack. A present but incomplete pack or
    // broken worktree link must fail the comparison.
    let root = psiv_testkit::runtime_pack_dir();
    if matches!(root.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        eprintln!("runtime pack not present, skipping flash-only census");
        return;
    }
    let manifest = fs::metadata(root.join(MANIFEST_NAME))
        .unwrap_or_else(|error| panic!("{MANIFEST_NAME}: {error}"));
    assert!(manifest.is_file(), "{MANIFEST_NAME} must be a file");
    let pack = Pack::load(&root);
    assert!(!pack.animations.is_empty());
    let changes = problems(&pack.flash_only(), &expected);
    assert!(changes.is_empty(), "{}", changes.join("\n"));
}

// Use the tracked zero-ROM pack for the fields unrelated to the branch.
fn synthetic() -> Pack {
    let template = Pack::load(&psiv_testkit::sandbox_pack());
    let mut pack = Pack {
        animations: vec![template.animations[0].clone(); 2],
        attacks: vec![template.attacks[0].clone(); 2],
        bodies: vec![template.bodies[0].clone(); 2],
    };
    for (i, id, symbol) in [(0, 7, "Synthetic"), (1, 8, "Sheeted")] {
        let animation = &mut pack.animations[i];
        animation.enemy_id = id;
        animation.symbol = symbol.into();
        animation.flash_timing_proven = true;
        animation.sprite_sheet_proven = true;
        animation.frame_sequence = Some(EnemyAnimationFrameSequence {
            frame_count: 2,
            frame_duration: 3,
            total_frames: 6,
            frame_durations: vec![],
            object_id: None,
            assignment_offset: String::new(),
            mapping_offset: String::new(),
            mapping_pointers: vec![],
            frame_timer_helper: None,
            timing_model: "fixed".into(),
        });
        pack.bodies[i].id = id;
        pack.attacks[i].id = id;
    }
    pack.attacks[0].status = "pending".into();
    pack.attacks[0].frames.clear();
    pack.attacks[1].status = "exact".into();
    pack.attacks[1].frames = (0..2)
        .map(|index| EnemyAttackFrame {
            index,
            low_priority_png: String::new(),
            high_priority_png: String::new(),
            duration: 3,
        })
        .collect();
    pack
}

#[test]
fn a_record_without_exact_attack_art_is_reported() {
    let mut pack = synthetic();
    pack.attacks.reverse();
    assert_eq!(pack.flash_only(), [(7, "Synthetic")]);
    pack.attacks[0].frames.pop();
    assert_eq!(pack.flash_only(), [(7, "Synthetic"), (8, "Sheeted")]);
}

#[test]
fn a_sheet_requires_proof_and_matching_nonzero_durations() {
    let mut pack = synthetic();
    let both = [(7, "Synthetic"), (8, "Sheeted")];
    for (fixed, durations, expected) in [
        (0, vec![], &both[..]),
        (0, vec![2, 4], &both[..1]),
        (3, vec![6, 0], &both[..]),
        (3, vec![6], &both[..]),
    ] {
        let sequence = pack.animations[1].frame_sequence.as_mut().unwrap();
        sequence.frame_duration = fixed;
        sequence.frame_durations = durations;
        assert_eq!(pack.flash_only(), expected);
    }

    let mut pack = synthetic();
    pack.animations[1].sprite_sheet_proven = false;
    assert_eq!(pack.flash_only(), both);
    pack.animations[1].sprite_sheet_proven = true;
    pack.attacks[1].status = "pending".into();
    assert_eq!(pack.flash_only(), both);
    pack.attacks.pop();
    assert_eq!(pack.flash_only(), both);

    let mut pack = synthetic();
    pack.animations[1]
        .frame_sequence
        .as_mut()
        .unwrap()
        .frame_count = 0;
    pack.attacks[1].frames.clear();
    assert_eq!(pack.flash_only(), both);
}

#[test]
fn a_flash_requires_a_body_and_proven_timing() {
    let mut pack = synthetic();
    pack.bodies.remove(0);
    assert!(pack.flash_only().is_empty());

    let mut pack = synthetic();
    pack.animations[0].flash_timing_proven = false;
    assert!(pack.flash_only().is_empty());
    pack.animations[0].flash_timing_proven = true;
    pack.animations[0]
        .frame_sequence
        .as_mut()
        .unwrap()
        .total_frames = 0;
    assert!(pack.flash_only().is_empty());
    pack.animations[0].frame_sequence = None;
    assert!(pack.flash_only().is_empty());
}

#[test]
fn an_id_outside_the_receipt_set_is_reported() {
    let found = [(4, "ProtectBit"), (2, "GunnerBit")];
    assert_eq!(
        problems(&found, &BTreeSet::from([4, 7])),
        [
            "unexpected flash-only (2, 'GunnerBit')",
            "expected flash-only id 7 has sheet art",
        ]
    );
    assert!(problems(&found[..1], &BTreeSet::from([4])).is_empty());
    // Gunner Bit has its own mapping art.
    assert!(!receipt_enemy_ids().contains(&2));
}
