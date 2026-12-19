use psiv_native_verify::order::{
    self, HEADER_BYTES, ORACLE_RAM_PARTY_OFFSET, ORIGINAL_PARTY, PARTY_PAYLOAD_OFFSET, SAVE_BYTES,
    WANTED_PARTY,
};

fn build_synthetic_sram(party: [u8; 5], slot: u16) -> Vec<u8> {
    let mut sram = vec![0_u8; SAVE_BYTES];
    // Fill synthetic odd payload bytes deterministically (no game data).
    let payload_len = (SAVE_BYTES - HEADER_BYTES) / 2;
    let mut payload = vec![0_u8; payload_len];
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte = ((index * 13 + 7) & 0xFF) as u8;
    }
    payload[PARTY_PAYLOAD_OFFSET..PARTY_PAYLOAD_OFFSET + 5].copy_from_slice(&party);
    for (index, &byte) in payload.iter().enumerate() {
        sram[HEADER_BYTES + 1 + 2 * index] = byte;
    }
    let checksum = (payload.iter().map(|&b| u32::from(b)).sum::<u32>() & 0xFFFF) as u16;
    let slot_bytes = slot.to_be_bytes();
    let sum_bytes = checksum.to_be_bytes();
    // Header lives on odd bytes 1..0x200.
    sram[1 + 2 * 0x12] = slot_bytes[0];
    sram[1 + 2 * 0x13] = slot_bytes[1];
    sram[1 + 2 * 0x14] = sum_bytes[0];
    sram[1 + 2 * 0x15] = sum_bytes[1];
    sram
}

#[test]
fn order_save_and_oracle_ram_negative_controls() {
    let source = build_synthetic_sram(ORIGINAL_PARTY, 0);
    let ordered = build_synthetic_sram(WANTED_PARTY, 0);
    let mut oracle_ram = vec![0_u8; 0x10000];
    oracle_ram[ORACLE_RAM_PARTY_OFFSET..ORACLE_RAM_PARTY_OFFSET + 5].copy_from_slice(&WANTED_PARTY);

    assert!(order::verify_saves(&source, &ordered).is_ok());
    assert!(order::verify_oracle_ram(&oracle_ram).is_ok());

    // Wrong save length.
    assert!(order::verify_saves(&source[..SAVE_BYTES - 1], &ordered).is_err());
    assert!(order::verify_saves(&source, &ordered[..SAVE_BYTES - 1]).is_err());

    // Wrong starting party or wrong committed party.
    let bad_start = build_synthetic_sram([0, 1, 2, 4, 255], 0);
    assert!(order::verify_saves(&bad_start, &ordered).is_err());
    let bad_end = build_synthetic_sram([4, 0, 1, 2, 255], 0);
    assert!(order::verify_saves(&source, &bad_end).is_err());

    // Extra changed byte outside 0x30a..0x30e (even byte and other payload byte).
    for index in [0x200_usize, 0x201, HEADER_BYTES + 1 + 2 * 0x30E] {
        let mut mutated = ordered.clone();
        mutated[index] ^= 0x01;
        assert!(
            order::verify_saves(&source, &mutated).is_err(),
            "{index:#x}"
        );
    }

    // Header mismatch.
    let mut header_changed = ordered.clone();
    header_changed[0] ^= 0x01;
    assert!(order::verify_saves(&source, &header_changed).is_err());

    // Nonzero slot in header (even if both source and ordered share it).
    let slot1_src = build_synthetic_sram(ORIGINAL_PARTY, 1);
    let slot1_ord = build_synthetic_sram(WANTED_PARTY, 1);
    assert!(order::verify_saves(&slot1_src, &slot1_ord).is_err());

    // Corrupted additive checksum (even if both source and ordered share it).
    let mut bad_sum_src = source.clone();
    let mut bad_sum_ord = ordered.clone();
    bad_sum_src[1 + 2 * 0x15] ^= 0x01;
    bad_sum_ord[1 + 2 * 0x15] ^= 0x01;
    assert!(order::verify_saves(&bad_sum_src, &bad_sum_ord).is_err());

    // Oracle RAM wrong byte or truncated buffer.
    let mut bad_ram = oracle_ram.clone();
    bad_ram[ORACLE_RAM_PARTY_OFFSET] = 1;
    assert!(order::verify_oracle_ram(&bad_ram).is_err());
    assert!(order::verify_oracle_ram(&oracle_ram[..ORACLE_RAM_PARTY_OFFSET + 4]).is_err());
}
