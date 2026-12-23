use super::write_save_atomic;

fn next_stage_seq(dir: &std::path::Path) -> u64 {
    let probe = kit_io::StagedFile::create(&dir.join("probe")).unwrap();
    let name = probe.path().file_name().unwrap().to_str().unwrap();
    let seq = name
        .strip_suffix(".tmp")
        .and_then(|s| s.rsplit('-').next())
        .and_then(|s| s.parse::<u64>().ok())
        .expect("staged filename contains sequence number");
    drop(probe);
    seq + 1
}

#[test]
fn preexisting_temp_link_cannot_truncate_another_save() {
    let dir = psiv_testkit::scratch_dir("atomic-save-link");
    let slot = dir.join("slot_1.sram");
    let other = dir.join("slot_2.sram");
    std::fs::write(&slot, b"existing save").unwrap();
    std::fs::write(&other, b"another save").unwrap();

    let pid = std::process::id();
    // Force a deterministic collision with `kit_io::StagedFile::create`'s
    // exact staging pattern (`slot_1.sram.<pid>-<seq>.tmp`): staging must
    // skip every pre-existing hard link without truncating `other`.
    let start = next_stage_seq(&dir);
    let mut links = Vec::new();
    for seq in start..start + 16 {
        let tmp = dir.join(format!("slot_1.sram.{pid}-{seq}.tmp"));
        std::fs::hard_link(&other, &tmp).unwrap();
        links.push(tmp);
    }
    write_save_atomic(&slot, b"new save").unwrap();
    assert_eq!(std::fs::read(&other).unwrap(), b"another save");
    assert_eq!(std::fs::read(&slot).unwrap(), b"new save");
    for tmp in &links {
        assert_eq!(std::fs::read(tmp).unwrap(), b"another save");
    }

    // Exhaust all 64 retry slots with hard links to `other`: write must
    // fail with `AlreadyExists` without truncating `slot` or `other`.
    let start_full = next_stage_seq(&dir);
    for seq in start_full..start_full + 96 {
        let tmp = dir.join(format!("slot_1.sram.{pid}-{seq}.tmp"));
        if !tmp.exists() {
            std::fs::hard_link(&other, &tmp).unwrap();
        }
    }
    let err = write_save_atomic(&slot, b"third save").unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&other).unwrap(), b"another save");
    assert_eq!(std::fs::read(&slot).unwrap(), b"new save");

    #[cfg(unix)]
    {
        let linked_slot = dir.join("slot_3.sram");
        std::os::unix::fs::symlink(&other, &linked_slot).unwrap();
        let err = write_save_atomic(&linked_slot, b"clobber").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(std::fs::read(&other).unwrap(), b"another save");
    }
}

#[cfg(unix)]
#[test]
fn mark_game_cleared_marks_writable_slots_even_when_an_earlier_slot_is_protected() {
    let dir = psiv_testkit::scratch_dir("mark-cleared-protected");
    let store = super::SaveStore::new(&dir);
    let base_save = psiv_core::RetailSave {
        snapshot: psiv_core::GameState::new().snapshot(),
        location: psiv_core::RetailLocation {
            world_index: 0,
            map_index_2: 0x010,
            map_index: 0x010,
            char_x: 16,
            char_y: 16,
        },
    };
    let slot0_target = dir.join("protected_slot0.sram");
    let slot0_bytes = psiv_core::RetailSlot::encode(&base_save, 0).unwrap();
    std::fs::write(&slot0_target, slot0_bytes.as_bytes()).unwrap();
    std::os::unix::fs::symlink(&slot0_target, dir.join("slot_1.sram")).unwrap();

    let slot1_bytes = psiv_core::RetailSlot::encode(&base_save, 1).unwrap();
    write_save_atomic(&dir.join("slot_2.sram"), slot1_bytes.as_bytes()).unwrap();

    // Slot 0 is a symlink and must be refused, but slot 1 must still receive
    // the cleared-game flag instead of being skipped.
    assert!(store.mark_game_cleared().is_err());
    let saved_target = std::fs::read(&slot0_target).unwrap();
    assert!(
        !psiv_core::RetailSlot::from_bytes(&saved_target, 0)
            .unwrap()
            .game_cleared()
    );
    let saved_slot1 = std::fs::read(dir.join("slot_2.sram")).unwrap();
    assert!(
        psiv_core::RetailSlot::from_bytes(&saved_slot1, 1)
            .unwrap()
            .game_cleared()
    );
}

#[test]
fn atomic_save_overwrites_cleanly_without_leaving_temp_files() {
    let dir = psiv_testkit::scratch_dir("atomic-save");
    let slot = dir.join("slot_1.sram");

    write_save_atomic(&slot, b"first-save").unwrap();
    assert_eq!(std::fs::read(&slot).unwrap(), b"first-save");

    write_save_atomic(&slot, b"second-save").unwrap();
    assert_eq!(std::fs::read(&slot).unwrap(), b"second-save");

    let entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(entries, vec![std::ffi::OsString::from("slot_1.sram")]);
}

#[test]
fn slots_of_probes_valid_and_invalid_slots_without_building_runtimes() {
    let pack_dir = psiv_testkit::runtime_pack_dir();
    if !pack_dir.join("manifest.json").is_file() {
        return;
    }
    let data = std::sync::Arc::new(psiv_data::GameData::load(&pack_dir).unwrap());
    let piata = data.map(psiv_data::MapId(0x010)).unwrap();
    let dir = psiv_testkit::scratch_dir("slots-of-probe");
    let store = super::SaveStore::new(&dir);

    assert_eq!(store.slots_of(&data), [false, false, false]);

    let mut base_save = psiv_core::RetailSave {
        snapshot: psiv_core::GameState::new().snapshot(),
        location: psiv_core::RetailLocation {
            world_index: 0,
            map_index_2: 0x010,
            map_index: 0x010,
            char_x: 16,
            char_y: 16,
        },
    };
    // Slot 0: valid save.
    let valid = psiv_core::RetailSlot::encode(&base_save, 0).unwrap();
    write_save_atomic(&dir.join("slot_1.sram"), valid.as_bytes()).unwrap();
    assert_eq!(store.slots_of(&data), [true, false, false]);

    // Slot 1: unknown map id -> rejected.
    base_save.location.map_index = 0xFFFF;
    let bad_map = psiv_core::RetailSlot::encode(&base_save, 1).unwrap();
    write_save_atomic(&dir.join("slot_2.sram"), bad_map.as_bytes()).unwrap();

    // Slot 2: out-of-bounds cell -> rejected.
    base_save.location.map_index = 0x010;
    base_save.location.char_x = (piata.dimensions.width_cells as u16) * 16;
    let oob = psiv_core::RetailSlot::encode(&base_save, 2).unwrap();
    write_save_atomic(&dir.join("slot_3.sram"), oob.as_bytes()).unwrap();
    assert_eq!(store.slots_of(&data), [true, false, false]);

    // Slot 2: unaligned pixel -> rejected.
    base_save.location.char_x = 17;
    let unaligned = psiv_core::RetailSlot::encode(&base_save, 2).unwrap();
    write_save_atomic(&dir.join("slot_3.sram"), unaligned.as_bytes()).unwrap();
    assert_eq!(store.slots_of(&data), [true, false, false]);

    // Slot 2: invalid vehicle_index -> rejected.
    base_save.location.char_x = 16;
    base_save.snapshot.vehicle_index = psiv_core::VEHICLE_INDEX_MAX + 1;
    let bad_vehicle = psiv_core::RetailSlot::encode(&base_save, 2).unwrap();
    write_save_atomic(&dir.join("slot_3.sram"), bad_vehicle.as_bytes()).unwrap();
    assert_eq!(store.slots_of(&data), [true, false, false]);

    // Slot 2: valid vehicle_index -> accepted.
    base_save.snapshot.vehicle_index = 0;
    let ok_slot2 = psiv_core::RetailSlot::encode(&base_save, 2).unwrap();
    write_save_atomic(&dir.join("slot_3.sram"), ok_slot2.as_bytes()).unwrap();
    assert_eq!(store.slots_of(&data), [true, false, true]);
}

#[test]
fn save_slot_summaries_decode_existing_sram_and_expose_on_title_session() {
    let sandbox = psiv_testkit::sandbox_pack();
    let data = psiv_data::GameData::load(&sandbox).expect("sandbox pack loads");
    let dir = psiv_testkit::scratch_dir("slot-summaries-sandbox");
    let store = super::SaveStore::new(&dir);

    let mut session = crate::Session::start(data.clone())
        .with_saves(store.clone())
        .field()
        .expect("field boot");
    session.set_text_speed(psiv_data::TextSpeed::Fast);
    assert_eq!(session.text_speed(), psiv_data::TextSpeed::Fast);

    // Save slot 0 via existing retail writer; zero format changes.
    session.save_slot(0).expect("save slot 0");
    let raw_bytes = std::fs::read(dir.join("slot_1.sram")).unwrap();
    assert_eq!(raw_bytes.len(), psiv_core::RETAIL_SLOT_FILE_BYTES);

    let summaries = store.slot_summaries(&data);
    let first = summaries[0].as_ref().expect("slot 0 summary");
    assert!(first.occupied);
    assert_eq!(first.map_id, session.runtime().map_id().0);
    assert!(!first.map_symbol.is_empty());
    assert_eq!(first.meseta, session.runtime().game().money());
    assert!(first.modified_secs.is_some());
    assert!(summaries[1].is_none());
    assert!(summaries[2].is_none());

    // Power on into title: title_slot_summaries exposes cached summaries cleanly.
    let title_session = crate::Session::start(data)
        .with_saves(store)
        .power_on()
        .expect("power on");
    let title_summaries = title_session.title_slot_summaries();
    assert_eq!(title_summaries[0].as_ref(), Some(first));
    assert!(title_summaries[1].is_none());
    assert!(title_summaries[2].is_none());
}
