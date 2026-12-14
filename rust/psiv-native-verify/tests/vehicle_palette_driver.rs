//! The vehicle palette driver's checks and failure latches:
//! `tools/native/native_vehicle_palette.gd`.
//!
//!     cargo test --manifest-path rust/Cargo.toml -p psiv-native-verify --test vehicle_palette_driver
//!
//! The real driver runs against a stub `field.tscn` (no extension, pack or
//! ROM): a single-canvas game (no per-actor `Sprite2D` nodes) whose
//! `debug_play_state` replays a scripted CRAM and whose
//! `debug_field_palette_sprite` exposes the mounted vehicle's full 160x32
//! sheet, placement and unoccluded mask while uploading the composited 320x224
//! field canvas to the viewport. Unfaulted, the driver captures `before` and
//! `during` and exits 0. Each negative control faults one validation the
//! driver makes: held line 2 changing, line 3 failing to change, sheet
//! transparency changing, the fixture moving, a stale viewport upload that
//! omits the line-3 palette change, and a wrong CRAM line. Each must exit
//! nonzero and leave no `during-viewport.png` behind.

#[path = "support/palette_driver.rs"]
mod palette_driver;

use palette_driver::{assert_fails, harness};

const DRIVER: &str = "tools/native/native_vehicle_palette.gd";
const OUTPUT_ENV: &str = "PSIV_VEHICLE_OUTPUT";
const CAPTURE: &str = "VEHICLE_CAPTURE";

const STUB: &str = r#"extends Node2D

const RAMP_R := [0, 32, 65, 98, 139, 172, 205, 238]
const RAMP_G := [0, 32, 68, 101, 137, 170, 206, 238]
const RAMP_B := [0, 32, 65, 98, 139, 172, 205, 238]
const CANVAS_ORIGIN := Vector2i(320, 78)
const VP_RECT := Rect2i(140, 96, 40, 32)
const MAP_RECT := Rect2i(460, 174, 40, 32)
const REGION_RECT := Rect2i(0, 0, 40, 32)

var fault := OS.get_environment("PSIV_STUB_FAULT")
var stub_tick := 0
var revision := 1
var words := []
var cell := [31, 49]
var canvas_sprite: Sprite2D
var sheet_image: Image

func _ready():
    for i in 64:
        words.append(0x002 * ((i % 7) + 1))
    for i in range(48, 64):
        words[i] = ((i & 7) << 1) | 0x040 | (((i >> 1) & 3) << 9)
    var camera := Camera2D.new()
    camera.position = Vector2(480, 190)
    add_child(camera)
    camera.make_current()
    canvas_sprite = Sprite2D.new()
    canvas_sprite.centered = false
    canvas_sprite.position = Vector2(CANVAS_ORIGIN)
    canvas_sprite.texture_filter = CanvasItem.TEXTURE_FILTER_NEAREST
    add_child(canvas_sprite)
    sheet_image = make_sheet(false, false)
    upload_canvas()

func rgba(w: int) -> Color:
    return Color8(RAMP_R[(w >> 1) & 7], RAMP_G[(w >> 5) & 7], RAMP_B[(w >> 9) & 7], 255)

func make_sheet(hole: bool, swap_indices: bool) -> Image:
    var image := Image.create(160, 32, false, Image.FORMAT_RGBA8)
    for y in 32:
        for x in 160:
            var index := (x + y) % 15
            if swap_indices:
                if index == 1:
                    index = 2
                elif index == 2:
                    index = 1
            if index != 0:
                image.set_pixel(x, y, rgba(words[48 + index]))
    if hole:
        image.set_pixel(1, 0, Color8(0, 0, 0, 0))
    return image

func upload_canvas():
    var canvas := Image.create(320, 224, false, Image.FORMAT_RGBA8)
    canvas.fill(Color8(12, 18, 28, 255))
    for y in REGION_RECT.size.y:
        for x in REGION_RECT.size.x:
            var px := sheet_image.get_pixel(REGION_RECT.position.x + x, REGION_RECT.position.y + y)
            if px.a8 > 0:
                canvas.set_pixel(VP_RECT.position.x + x, VP_RECT.position.y + y, px)
    canvas_sprite.texture = ImageTexture.create_from_image(canvas)

func _physics_process(_delta):
    stub_tick += 1
    if stub_tick == 61:
        if fault != "line3-unchanged":
            for i in range(49, 64):
                words[i] = 0x0EEE if (i % 2 == 0) else 0x0ACA
            revision += 1
        if fault == "line2-changed":
            words[34] ^= 0x002
            revision += 1
        if fault == "moved":
            cell = [32, 49]
        sheet_image = make_sheet(fault == "alpha", fault == "line3-unchanged")
        if fault != "stale-viewport":
            upload_canvas()

func debug_field_palette_sprite(kind: String, object_id: int) -> Dictionary:
    if kind != "vehicle" or object_id >= 0:
        return {"status": "absent", "match_count": 0}
    var mask := PackedByteArray()
    mask.resize(REGION_RECT.size.x * REGION_RECT.size.y)
    for y in REGION_RECT.size.y:
        for x in REGION_RECT.size.x:
            var px := sheet_image.get_pixel(REGION_RECT.position.x + x, REGION_RECT.position.y + y)
            mask[y * REGION_RECT.size.x + x] = 1 if px.a8 > 0 else 0
    return {
        "status": "found",
        "match_count": 1,
        "sheet": "LandRover",
        "cram_line": 2 if fault == "wrong-line" else 3,
        "live_palette": true,
        "frame": 0,
        "region_rect": REGION_RECT,
        "viewport_rect": VP_RECT,
        "map_rect": MAP_RECT,
        "sheet_image": sheet_image,
        "unoccluded_mask": mask,
    }

func debug_play_state() -> String:
    return JSON.stringify({
        "tick": stub_tick,
        "cell": cell,
        "dialogue": false,
        "cram": {"live": true, "revision": revision, "words": words},
    })
"#;

#[test]
fn an_unfaulted_run_captures_both_and_succeeds() {
    let Some(harness) = harness() else { return };
    let run = harness.run("");
    let log = &run.log;
    assert_eq!(run.code, Some(0), "{log}");
    for label in ["before", "during"] {
        assert!(
            log.contains(&format!("VEHICLE_CAPTURE {label}")),
            "no {label} capture\n{log}"
        );
        for suffix in ["sheet.png", "vehicle.png", "viewport.png"] {
            assert!(
                run.output.join(format!("{label}-{suffix}")).is_file(),
                "{label}-{suffix}\n{log}"
            );
        }
    }
}

#[test]
fn negative_control_held_line_2_changes() {
    assert_fails("line2-changed", "held line 2 changed", &["before"]);
}

#[test]
fn negative_control_line_3_does_not_change() {
    assert_fails(
        "line3-unchanged",
        "vehicle line 3 did not change",
        &["before"],
    );
}

#[test]
fn negative_control_transparency_changes() {
    assert_fails("alpha", "vehicle sheet transparency changed", &["before"]);
}

#[test]
fn negative_control_fixture_moves() {
    assert_fails(
        "moved",
        "fixture moved during the palette change",
        &["before"],
    );
}

#[test]
fn negative_control_stale_viewport_during_tone() {
    assert_fails("stale-viewport", "viewport pixel", &["before"]);
}

#[test]
fn negative_control_wrong_cram_line() {
    assert_fails(
        "wrong-line",
        "vehicle is not drawn on live CRAM line 3",
        &[],
    );
}
