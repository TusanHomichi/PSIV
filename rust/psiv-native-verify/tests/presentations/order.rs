use std::path::Path;

use psiv_compare::{HEIGHT, WIDTH};
use psiv_native_verify::order::{
    self, HEADER_BYTES, MENU_REGION_SPECS, ORACLE_RAM_PARTY_OFFSET, ORIGINAL_PARTY, OrderPaths,
    PARTY_PAYLOAD_OFFSET, SAVE_BYTES, WANTED_PARTY,
};
use psiv_native_verify::sha256;
use psiv_pack::png::encode_rgb;
use serde_json::{Value, json};

use crate::helpers::{run_cli, solid_rgb_png, write_rgb_png};

struct OrderFixture {
    paths: OrderPaths,
    out: std::path::PathBuf,
    source: Vec<u8>,
    ordered: Vec<u8>,
    oracle_ram: Vec<u8>,
    receipt: Value,
}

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

fn synthetic_route_receipt() -> Value {
    let party_status_before = json!([
        {"id": 1.0, "hp": 120, "status": "ok"},
        {"id": 0.0, "hp": 110, "status": "ok"},
        {"id": 2.0, "hp": 90, "status": "ok"},
        {"id": 4.0, "hp": 140, "status": "ok"},
    ]);
    let party_status_after = json!([
        {"id": 4.0, "hp": 140, "status": "ok"},
        {"id": 1.0, "hp": 120, "status": "ok"},
        {"id": 0.0, "hp": 110, "status": "ok"},
        {"id": 2.0, "hp": 90, "status": "ok"},
    ]);
    let party_resources_before = json!([
        {"id": 1, "tp": 40},
        {"id": 0, "tp": 30},
        {"id": 2, "tp": 55},
        {"id": 4, "tp": 12},
    ]);
    let party_resources_after = json!([
        {"id": 4, "tp": 12},
        {"id": 1, "tp": 40},
        {"id": 0, "tp": 30},
        {"id": 2, "tp": 55},
    ]);
    let mut base = json!({
        "map": 0xA7,
        "cell": [68, 66],
        "money": 4321,
        "inventory": [1, 2, 3],
        "flags": [0x37],
        "leader": 1,
        "party_status": party_status_before,
        "party_resources": party_resources_before,
    });
    let mut committed = json!({
        "map": 0xA7,
        "cell": [68, 66],
        "money": 4321,
        "inventory": [1, 2, 3],
        "flags": [0x37],
        "leader": 4.0,
        "party_status": party_status_after,
        "party_resources": party_resources_after,
    });
    for state in [&mut base, &mut committed] {
        state["camp"] = Value::Null;
        state["battle"] = Value::Null;
        for key in ["scene", "title", "dialogue", "stepping", "transition"] {
            state[key] = json!(false);
        }
    }
    let draft = |mode: &str, chosen: &[u8], remaining: &[u8]| {
        let mut state = if mode == "OrderDone" {
            committed.clone()
        } else {
            base.clone()
        };
        state["camp"] = json!({
            "mode":mode, "state":1, "order_cursor":0,
            "order_chosen":chosen, "order_remaining":remaining,
        });
        state
    };
    let mut saved = committed.clone();
    saved["camp"] = json!({"mode":"SaveResult", "save":0, "message":"FILE SAVED"});
    json!({
        "complete": true,
        "battles": 0,
        "checkpoints": [
            {"name": "CONTINUE-BioPlant-order", "state": base},
            {"name": "order-open", "state": draft("Order", &[], &[1,0,2,4])},
            {"name": "order-picked", "state": draft("Order", &[4], &[1,0,2])},
            {"name": "order-undone", "state": draft("Order", &[], &[1,0,2,4])},
            {"name": "order-cancelled", "state": draft("State", &[], &[1,0,2,4])},
            {"name": "order-committed", "state": draft("OrderDone", &[4,1,0,2], &[])},
            {"name": "BioPlant-Gryz-leading", "state": committed},
            {"name": "Saved", "state": saved},
        ],
    })
}

fn paint_retail_rect(pixels: &mut [u8], rect: [usize; 4], base: [u8; 3]) {
    for y in rect[1]..rect[3] {
        for x in rect[0]..rect[2] {
            let offset = (y * WIDTH + x) * 3;
            pixels[offset] = base[0].wrapping_add((x & 0x1F) as u8);
            pixels[offset + 1] = base[1].wrapping_add((y & 0x1F) as u8);
            pixels[offset + 2] = base[2];
        }
    }
}

fn native_1280x800_from_retail(retail: &[u8], border: [u8; 3]) -> Vec<u8> {
    let mut pixels = vec![0_u8; 1280 * 800 * 3];
    for chunk in pixels.as_chunks_mut::<3>().0 {
        *chunk = border;
    }
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let src = (y * WIDTH + x) * 3;
            let rgb = &retail[src..src + 3];
            for dy in 0..3 {
                for dx in 0..3 {
                    let dst = ((64 + y * 3 + dy) * 1280 + (160 + x * 3 + dx)) * 3;
                    pixels[dst..dst + 3].copy_from_slice(rgb);
                }
            }
        }
    }
    pixels
}

fn write_order_fixture(root: &Path) -> OrderFixture {
    let route_dir = root.join("route");
    let oracle_frames = root.join("oracle-frames");
    std::fs::create_dir_all(&route_dir).unwrap();
    std::fs::create_dir_all(&oracle_frames).unwrap();

    let source = build_synthetic_sram(ORIGINAL_PARTY, 0);
    let ordered = build_synthetic_sram(WANTED_PARTY, 0);
    let source_path = root.join("source.sram");
    let ordered_path = root.join("ordered.sram");
    std::fs::write(&source_path, &source).unwrap();
    std::fs::write(&ordered_path, &ordered).unwrap();

    let mut oracle_ram = vec![0_u8; 0x10000];
    oracle_ram[ORACLE_RAM_PARTY_OFFSET..ORACLE_RAM_PARTY_OFFSET + 5].copy_from_slice(&WANTED_PARTY);
    let oracle_ram_path = root.join("oracle_ram.bin");
    std::fs::write(&oracle_ram_path, &oracle_ram).unwrap();

    let receipt = synthetic_route_receipt();
    let route_path = route_dir.join("route.json");
    std::fs::write(&route_path, serde_json::to_string(&receipt).unwrap()).unwrap();

    let mismatch_oracle = solid_rgb_png(WIDTH as u32, HEIGHT as u32, [9, 9, 9]);
    let match_frames: [(&str, &[u64], [u8; 3]); 4] = [
        ("order-open", &[1832, 1845], [20, 40, 60]),
        ("order-picked", &[1880], [50, 80, 110]),
        ("order-undone", &[1915], [80, 120, 160]),
        ("order-committed", &[1985], [110, 150, 190]),
    ];

    for (spec, (expected_label, chosen_frames, color)) in
        MENU_REGION_SPECS.iter().zip(match_frames.iter())
    {
        assert_eq!(spec.label, *expected_label);
        // Oracle retail frame has a different background outside the compared rect.
        let mut oracle_retail = vec![0_u8; WIDTH * HEIGHT * 3];
        for px in oracle_retail.as_chunks_mut::<3>().0 {
            *px = [1, 2, 3];
        }
        paint_retail_rect(&mut oracle_retail, spec.rect, *color);
        let oracle_match_png =
            encode_rgb(WIDTH as u32, HEIGHT as u32, &oracle_retail).expect("encode oracle match");

        for frame in spec.frame_start..spec.frame_end_exclusive {
            let bytes = if chosen_frames.contains(&frame) {
                &oracle_match_png
            } else {
                &mismatch_oracle
            };
            std::fs::write(oracle_frames.join(format!("frame_{frame}.png")), bytes).unwrap();
        }

        // Native retail surface differs OUTSIDE `spec.rect` (proving bounded comparison),
        // and matches every pixel INSIDE `spec.rect`.
        let mut native_retail = vec![0_u8; WIDTH * HEIGHT * 3];
        for px in native_retail.as_chunks_mut::<3>().0 {
            *px = [200, 100, 50];
        }
        paint_retail_rect(&mut native_retail, spec.rect, *color);
        let native_1280 = native_1280x800_from_retail(&native_retail, [15, 25, 35]);
        write_rgb_png(
            &route_dir.join(format!("{}.png", spec.label)),
            1280,
            800,
            &native_1280,
        );
    }

    OrderFixture {
        paths: OrderPaths {
            source: source_path,
            ordered: ordered_path,
            route: route_path,
            oracle_ram: oracle_ram_path,
            oracle_frames,
        },
        out: root.join("order-verdict.json"),
        source,
        ordered,
        oracle_ram,
        receipt,
    }
}

#[test]
fn valid_order_fixture_passes_api_and_cli_with_exact_receipt_schema() {
    let root = psiv_testkit::scratch_dir("order-pass");
    let fixture = write_order_fixture(&root);

    let verdict = order::verify(&fixture.paths).unwrap();
    assert!(verdict.complete);
    assert_eq!(verdict.source_sha256, sha256(&fixture.source));
    assert_eq!(verdict.ordered_sha256, sha256(&fixture.ordered));
    assert_eq!(verdict.oracle_ram_sha256, sha256(&fixture.oracle_ram));
    assert_eq!(verdict.party_before, ORIGINAL_PARTY);
    assert_eq!(verdict.party_after, WANTED_PARTY);
    assert_eq!(
        verdict.changed_payload_offsets,
        ["0x30a", "0x30b", "0x30c", "0x30d"]
    );
    let matched_frames: Vec<u64> = verdict
        .menu_regions
        .iter()
        .map(|r| r.oracle_frame)
        .collect();
    // order-open matched 1832 and 1845 -> must record the earliest match (1832).
    assert_eq!(matched_frames, [1832, 1880, 1915, 1985]);
    assert_eq!(verdict.menu_regions[0].region, [16, 104, 144, 184]);
    assert_eq!(verdict.menu_regions[3].region, [88, 104, 144, 184]);
    for region in &verdict.menu_regions {
        assert_eq!(region.different_pixels, 0);
        assert_eq!(region.rmse, 0.0);
    }

    let output = run_cli(&[
        "order",
        "--source",
        fixture.paths.source.to_str().unwrap(),
        "--ordered",
        fixture.paths.ordered.to_str().unwrap(),
        "--route",
        fixture.paths.route.to_str().unwrap(),
        "--oracle-ram",
        fixture.paths.oracle_ram.to_str().unwrap(),
        "--oracle-frames",
        fixture.paths.oracle_frames.to_str().unwrap(),
        "--out",
        fixture.out.to_str().unwrap(),
    ]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout_json: Value = serde_json::from_slice(&output.stdout).unwrap();
    let file_json: Value = serde_json::from_slice(&std::fs::read(&fixture.out).unwrap()).unwrap();
    assert_eq!(stdout_json, file_json);
    assert_eq!(file_json["complete"], true);
    assert_eq!(
        file_json["changed_payload_offsets"],
        json!(["0x30a", "0x30b", "0x30c", "0x30d"])
    );
    assert_eq!(file_json["menu_regions"][0]["oracle_frame"], 1832);
    assert_eq!(file_json["menu_regions"][0]["rmse"], json!(0.0));
}

#[test]
fn order_save_and_oracle_ram_negative_controls() {
    let root = psiv_testkit::scratch_dir("order-saves");
    let fixture = write_order_fixture(&root);

    // Wrong save length.
    assert!(order::verify_saves(&fixture.source[..SAVE_BYTES - 1], &fixture.ordered).is_err());
    assert!(order::verify_saves(&fixture.source, &fixture.ordered[..SAVE_BYTES - 1]).is_err());

    // Wrong starting party or wrong committed party.
    let bad_start = build_synthetic_sram([0, 1, 2, 4, 255], 0);
    assert!(order::verify_saves(&bad_start, &fixture.ordered).is_err());
    let bad_end = build_synthetic_sram([4, 0, 1, 2, 255], 0);
    assert!(order::verify_saves(&fixture.source, &bad_end).is_err());

    // Extra changed byte outside 0x30a..0x30e (even byte and other payload byte).
    for index in [0x200_usize, 0x201, HEADER_BYTES + 1 + 2 * 0x30E] {
        let mut mutated = fixture.ordered.clone();
        mutated[index] ^= 0x01;
        assert!(
            order::verify_saves(&fixture.source, &mutated).is_err(),
            "{index:#x}"
        );
    }

    // Header mismatch.
    let mut header_changed = fixture.ordered.clone();
    header_changed[0] ^= 0x01;
    assert!(order::verify_saves(&fixture.source, &header_changed).is_err());

    // Nonzero slot in header (even if both source and ordered share it).
    let slot1_src = build_synthetic_sram(ORIGINAL_PARTY, 1);
    let slot1_ord = build_synthetic_sram(WANTED_PARTY, 1);
    assert!(order::verify_saves(&slot1_src, &slot1_ord).is_err());

    // Corrupted additive checksum (even if both source and ordered share it).
    let mut bad_sum_src = fixture.source.clone();
    let mut bad_sum_ord = fixture.ordered.clone();
    bad_sum_src[1 + 2 * 0x15] ^= 0x01;
    bad_sum_ord[1 + 2 * 0x15] ^= 0x01;
    assert!(order::verify_saves(&bad_sum_src, &bad_sum_ord).is_err());

    // Oracle RAM wrong byte or truncated buffer.
    let mut bad_ram = fixture.oracle_ram.clone();
    bad_ram[ORACLE_RAM_PARTY_OFFSET] = 1;
    assert!(order::verify_oracle_ram(&bad_ram).is_err());
    assert!(order::verify_oracle_ram(&fixture.oracle_ram[..ORACLE_RAM_PARTY_OFFSET + 4]).is_err());
}

#[test]
fn order_route_receipt_negative_controls() {
    let root = psiv_testkit::scratch_dir("order-receipt");
    let fixture = write_order_fixture(&root);
    let good = fixture.receipt;

    assert!(order::verify_route_receipt(&good).is_ok());
    // Each legacy checkpoint must prove the action, including the undo
    // and cancellation that leave the committed party unchanged.
    for (dst, src) in [(2, 1), (3, 2), (4, 3), (5, 6), (7, 6)] {
        let mut bad = good.clone();
        bad["checkpoints"][dst]["state"]["camp"] =
            good["checkpoints"][src]["state"]["camp"].clone();
        assert!(
            order::verify_route_receipt(&bad).is_err(),
            "idle checkpoint {dst}"
        );
    }
    let mut swapped = good.clone();
    swapped["checkpoints"].as_array_mut().unwrap().swap(2, 3);
    assert!(order::verify_route_receipt(&swapped).is_err());

    let mut incomplete = good.clone();
    incomplete["complete"] = json!(false);
    assert!(order::verify_route_receipt(&incomplete).is_err());

    let mut fought = good.clone();
    fought["battles"] = json!(1);
    assert!(order::verify_route_receipt(&fought).is_err());

    let mut missing_cp = good.clone();
    missing_cp["checkpoints"].as_array_mut().unwrap().pop();
    assert!(order::verify_route_receipt(&missing_cp).is_err());

    // Mutate unchanged field on pre-commit checkpoints (`order-open`..`order-cancelled`).
    for idx in 1..=4 {
        let mut bad = good.clone();
        bad["checkpoints"][idx]["state"]["money"] = json!(9999);
        assert!(order::verify_route_receipt(&bad).is_err(), "idx={idx}");
    }

    // Mutate committed checkpoints (`order-committed`, `BioPlant-Gryz-leading`, `Saved`).
    for idx in 5..=7 {
        let mut bad_leader = good.clone();
        bad_leader["checkpoints"][idx]["state"]["leader"] = json!(1);
        assert!(order::verify_route_receipt(&bad_leader).is_err());

        let mut bad_order = good.clone();
        bad_order["checkpoints"][idx]["state"]["party_status"]
            .as_array_mut()
            .unwrap()
            .swap(0, 1);
        assert!(order::verify_route_receipt(&bad_order).is_err());

        let mut bad_stat = good.clone();
        bad_stat["checkpoints"][idx]["state"]["party_status"][0]["hp"] = json!(139);
        assert!(order::verify_route_receipt(&bad_stat).is_err());

        let mut bad_tp = good.clone();
        bad_tp["checkpoints"][idx]["state"]["party_resources"][0]["tp"] = json!(11);
        assert!(order::verify_route_receipt(&bad_tp).is_err());

        let mut bad_flags = good.clone();
        bad_flags["checkpoints"][idx]["state"]["flags"] = json!([0x37, 0x38]);
        assert!(order::verify_route_receipt(&bad_flags).is_err());
    }
}

#[test]
fn order_pixel_controls_mask_no_pixel_and_fail_closed_on_bad_captures() {
    let root = psiv_testkit::scratch_dir("order-pixels");
    let fixture = write_order_fixture(&root);
    let route_dir = fixture.paths.route.parent().unwrap();

    // Single-pixel edit inside `order-committed` corner (88, 104) must fail: no masked pixels.
    let committed_path = route_dir.join("order-committed.png");
    let original_committed = std::fs::read(&committed_path).unwrap();
    let mut rgb = psiv_compare::read_rgb(&original_committed).unwrap();
    for dy in 0..3 {
        for dx in 0..3 {
            let offset = ((64 + 104 * 3 + dy) * 1280 + (160 + 88 * 3 + dx)) * 3;
            rgb.pixels[offset] ^= 0x01;
        }
    }
    write_rgb_png(&committed_path, 1280, 800, &rgb.pixels);
    let error = order::verify(&fixture.paths).unwrap_err();
    assert!(
        error.contains("no exact ORDER region match for order-committed"),
        "{error}"
    );

    // CLI failure exits 1 and does not write `--out`.
    let fail = run_cli(&[
        "order",
        "--source",
        fixture.paths.source.to_str().unwrap(),
        "--ordered",
        fixture.paths.ordered.to_str().unwrap(),
        "--route",
        fixture.paths.route.to_str().unwrap(),
        "--oracle-ram",
        fixture.paths.oracle_ram.to_str().unwrap(),
        "--oracle-frames",
        fixture.paths.oracle_frames.to_str().unwrap(),
        "--out",
        fixture.out.to_str().unwrap(),
    ]);
    assert_eq!(fail.status.code(), Some(1));
    assert!(!fixture.out.exists());

    // Restore valid committed capture, then test wrong native dimensions (320x224 != 1280x800).
    std::fs::write(&committed_path, &original_committed).unwrap();
    let open_path = route_dir.join("order-open.png");
    let original_open = std::fs::read(&open_path).unwrap();
    std::fs::write(
        &open_path,
        solid_rgb_png(WIDTH as u32, HEIGHT as u32, [0, 0, 0]),
    )
    .unwrap();
    let dim_err = order::verify(&fixture.paths).unwrap_err();
    assert!(dim_err.contains("1280x800"), "{dim_err}");
    std::fs::write(&open_path, &original_open).unwrap();

    // Missing oracle frame inside range is rejected even when another frame in range matched.
    std::fs::remove_file(fixture.paths.oracle_frames.join("frame_1858.png")).unwrap();
    assert!(order::verify(&fixture.paths).is_err());
}
