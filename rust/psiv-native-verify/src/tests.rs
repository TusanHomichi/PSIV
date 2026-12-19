use serde_json::json;

use super::*;

fn fixture() -> (Value, Value) {
    let mut rows: Vec<_> = (1..=50).map(|n| json!({"label":format!("zema-page-{n:02}"),"frame":n,
        "capture":format!("/run/zema-page-{n:02}.png"),"state":{"map":36.0,"dialogue_page":{"ready":true,"tree":105,"lines":[n.to_string()]}}})).collect();
    for (label, y) in [("igglanova-halfway", 176), ("igglanova-arrived", 192)] {
        rows.push(
            json!({"label":label,"capture":format!("/run/{label}.png"),"state":{"map":36.0,
            "temporary_objects":[{"id":392.0,"position":[480.0,y]}]}}),
        );
    }
    let mut words = vec![json!(0); 48];
    words.extend((0..16).map(|n| json!(n)));
    rows.push(json!({"label":"zema-restored","capture":"/run/zema-restored.png","state":{"map":36.0,"flags":[55.0],
        "active_npcs":(0..7).map(|n|json!(f64::from(n))).collect::<Vec<_>>(),
        "npc_sheets":(0..7).map(|n|json!({"index":f64::from(n),"sheet":format!("normal-{n}")})).collect::<Vec<_>>(),
        "cram":{"live":true,"words":words}}}));
    let map = json!({"map_effects":[{"paths":[{"deferred_effects":[{"at":"0x051E56",
        "words_hex":(0..16).map(|n|format!("0x{n:x}")).collect::<Vec<_>>(),
        "affects":{"npc_sheets":(0..7).map(|n|json!({"npc_index":n,"to":format!("normal-{n}")})).collect::<Vec<_>>()}}]}]}]});
    (json!({"observations":rows}), map)
}

#[test]
fn schema_and_pinned_identity_reject_ambiguous_addresses() {
    let good = json!([{"frame":1,"label":"state"},{"frame":1,"label":"shot","capture":true}]);
    assert_eq!(requests(&good, None).unwrap(), good);
    for bad in [
        json!([]),
        json!([{"frame":true,"label":"a"}]),
        json!([{"frame":1.5,"label":"a"}]),
        json!([{"frame":0,"label":"a"}]),
        json!([{"frame":2,"label":"a"},{"frame":1,"label":"b"}]),
        json!([{"frame":1,"label":".."}]),
        json!([{"frame":1,"label":""}]),
        json!([{"frame":1,"label":"a","capture":"yes"}]),
        json!([{"frame":1,"label":"a","capture":null}]),
        json!([[1, "a", false]]),
        json!([{"frame":1,"label":"a","extra":true}]),
        json!([{"frame":1,"label":"a"},{"frame":1,"label":"a"}]),
    ] {
        assert!(requests(&bad, None).is_err(), "{bad}");
    }
    let null_pin = json!({"tape_sha256": null, "requests": good});
    assert!(requests(&null_pin, None).is_err());
    assert!(requests(&null_pin, Some(&"a".repeat(64))).is_err());
    let manifest = json!({"tape_sha256":"a".repeat(64),"requests":good});
    assert!(requests(&json!(["a".repeat(64), good]), Some(&"a".repeat(64))).is_err());
    assert!(requests(&manifest, Some(&"a".repeat(64))).is_ok());
    assert!(requests(&manifest, Some(&"b".repeat(64))).is_err());
    assert!(requests(&manifest, None).is_err());
    assert!(
        requests(
            &json!({"tape_sha256":"A".repeat(64),"requests":good}),
            Some(&"A".repeat(64))
        )
        .is_err()
    );
}

#[test]
fn capture_dimensions_are_checked_before_allocating_pixels() {
    let root = psiv_testkit::scratch_dir("viewport-header");
    let path = root.join("shot.png");
    let mut image = psiv_pack::png::encode_rgb(1, 1, &[0; 3]).unwrap();
    // Two valid IHDRs with a one-pixel IDAT. The first would reserve more
    // than isize::MAX bytes on a 64-bit machine. The second requires decode.
    for (width, height, crc) in [
        (i32::MAX as u32, i32::MAX as u32, 0x9bab_9c31_u32),
        (1280, 800, 0xf3fa_58ac),
    ] {
        image[16..20].copy_from_slice(&width.to_be_bytes());
        image[20..24].copy_from_slice(&height.to_be_bytes());
        image[29..33].copy_from_slice(&crc.to_be_bytes());
        std::fs::write(&path, &image).unwrap();
        let error = viewport_png(&path).unwrap_err();
        if width == 1280 {
            assert!(error.contains("IDAT"), "{error}");
        } else if usize::BITS == 64 {
            assert!(error.contains("1280x800"), "{error}");
        }
    }
}

#[test]
fn receipts_require_exact_frames_complete_state_and_unchanged_capture_bytes() {
    let root = psiv_testkit::scratch_dir("native-verify");
    let path = root.join("shot.png");
    let mut pixels = vec![0; 1280 * 800 * 3];
    let png = psiv_pack::png::encode_rgb(1280, 800, &pixels).unwrap();
    std::fs::write(&path, &png).unwrap();
    let wants = json!([{"label":"shot","frame":2,"capture":true}]);
    let row = json!({"label":"shot","frame":2,"state":{"map":0,"cell":[0,0]},"capture":path,"capture_file_sha256":sha256(&png)});
    let report = json!({"observations":[row]});
    assert!(receipt(&wants, &report, &root).is_ok());
    for bad in [Value::Null, json!({}), json!({"observations":[]})] {
        assert!(receipt(&wants, &bad, &root).is_err());
    }
    for (key, value) in [
        ("frame", json!(3)),
        ("frame", json!(2.0)),
        ("frame", json!(true)),
        ("state", Value::Null),
        ("state", json!({})),
        ("label", json!("other")),
    ] {
        let mut bad = report.clone();
        bad["observations"][0][key] = value;
        assert!(receipt(&wants, &bad, &root).is_err());
    }
    // A decodable image that no longer matches the original hash must fail.
    pixels[0] ^= 1;
    let changed = psiv_pack::png::encode_rgb(1280, 800, &pixels).unwrap();
    std::fs::write(&path, changed).unwrap();
    assert!(receipt(&wants, &report, &root).is_err());
    // Matching the supplied digest is insufficient for invalid image data.
    std::fs::write(&path, b"png").unwrap();
    let mut malformed = report.clone();
    malformed["observations"][0]["capture_file_sha256"] = json!(sha256(b"png"));
    assert!(receipt(&wants, &malformed, &root).is_err());
    assert!(receipt(&wants, &report, &root).is_err());
    std::fs::remove_file(&path).unwrap();
    assert!(receipt(&wants, &report, &root).is_err());
}

#[test]
fn zema_pages_entrance_live_cram_and_every_restored_sheet_are_required() {
    let (native, map) = fixture();
    assert_eq!(
        zema::verify_state(&native, &map).unwrap().resident_sheets,
        7
    );
    for (pointer, value) in [
        ("/observations/0/state/dialogue_page/ready", json!(false)),
        ("/observations/1/state/dialogue_page/lines", json!(["1"])),
        ("/observations/1/frame", json!(1)),
        (
            "/observations/50/state/temporary_objects/0/position",
            json!([480, 175]),
        ),
        ("/observations/52/state/cram/live", json!(false)),
        ("/observations/52/state/cram/words/49", json!(0)),
        (
            "/observations/52/state/npc_sheets/0/sheet",
            json!("petrified"),
        ),
        ("/observations/52/state/active_npcs/0", json!(1)),
        ("/observations/52/state/active_npcs/0", json!(0.5)),
        ("/observations/52/state/npc_sheets/0/index", json!(1)),
    ] {
        let mut bad = native.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(zema::verify_state(&bad, &map).is_err(), "{pointer}");
    }
    let mut extra = native.clone();
    extra["observations"][52]["state"]["npc_sheets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"index":7,"sheet":"extra"}));
    assert!(zema::verify_state(&extra, &map).is_err());
    let mut wrong = native.clone();
    wrong["observations"][52]["state"]["npc_sheets"][0]["index"] = json!(7);
    assert!(zema::verify_state(&wrong, &map).is_err());
    let mut bad = native.clone();
    bad["observations"].as_array_mut().unwrap().remove(0);
    assert!(zema::verify_state(&bad, &map).is_err());
    let mut bad = native.clone();
    bad["observations"]
        .as_array_mut()
        .unwrap()
        .push(native["observations"][0].clone());
    assert!(zema::verify_state(&bad, &map).is_err());
}

#[test]
fn replacement_mapping_must_cover_seven_distinct_active_residents() {
    let (native, map) = fixture();
    let pointer = "/map_effects/0/paths/0/deferred_effects/0/affects/npc_sheets";
    // Reproduce the review bug: no/partial mappings formerly let all seven
    // captured residents stay petrified and still declared success.
    for count in [0, 1, 6] {
        let mut bad_map = map.clone();
        bad_map
            .pointer_mut(pointer)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .truncate(count);
        let mut petrified = native.clone();
        for sheet in petrified["observations"][52]["state"]["npc_sheets"]
            .as_array_mut()
            .unwrap()
        {
            sheet["sheet"] = json!("petrified");
        }
        assert!(zema::verify_state(&petrified, &bad_map).is_err());
        assert!(zema::verify_state(&native, &bad_map).is_err());
    }
    for replacement in [json!(1), json!(7)] {
        let mut bad = map.clone();
        bad.pointer_mut(pointer).unwrap()[0]["npc_index"] = replacement;
        assert!(zema::verify_state(&native, &bad).is_err());
    }
    let mut bad = map.clone();
    bad.pointer_mut(pointer).unwrap()[0]["to"] = json!("wrong-target");
    assert!(zema::verify_state(&native, &bad).is_err());
    let mut bad = map.clone();
    bad["map_effects"][0]["paths"][0]["deferred_effects"][0]["words_hex"]
        .as_array_mut()
        .unwrap()
        .pop();
    assert!(zema::verify_state(&native, &bad).is_err());
}

/// Every observation Zema hands on for decoding is the capture its own label
/// wrote (`<label>.png`, as [`receipt`] pins it): a missing capture, another
/// observation's file or a non-path is refused before decoding opens anything.
#[test]
fn zema_captures_are_each_observations_own_file() {
    let (native, map) = fixture();
    let result = zema::verify_state(&native, &map).unwrap();
    assert_eq!(result.captures[0].path, "/run/zema-page-01.png");
    for (index, capture) in [
        (0, Value::Null),
        (0, json!("/run/zema-page-02.png")),
        (0, json!("")),
        (0, json!(7)),
        (50, json!("/run/page.png")),
        (52, Value::Null),
    ] {
        let mut bad = native.clone();
        bad["observations"][index]["capture"] = capture.clone();
        let error = zema::verify_state(&bad, &map).unwrap_err();
        assert!(error.contains("capture"), "{index} {capture}: {error}");
    }
    let mut missing = native.clone();
    missing["observations"][3]
        .as_object_mut()
        .unwrap()
        .remove("capture");
    assert!(
        zema::verify_state(&missing, &map)
            .unwrap_err()
            .contains("capture")
    );
}

/// A capture directory whose path is not UTF-8 can name no capture a JSON
/// report could match: refused, not compared as two absent strings.
#[cfg(unix)]
#[test]
fn a_capture_path_that_is_not_utf8_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let root = Path::new(std::ffi::OsStr::from_bytes(b"run-\xff"));
    let wants = json!([{"label":"shot","frame":2,"capture":true}]);
    // The report names no capture path at all; the check fails before opening
    // disk, so macOS APFS does not have to create a non-UTF-8 path.
    let report = json!({"observations":[{"label":"shot","frame":2,"state":{"map":0,"cell":[0,0]},
        "capture_file_sha256":sha256(b"png")}]});
    let error = receipt(&wants, &report, root).unwrap_err();
    assert!(error.contains("UTF-8"), "{error}");
}
