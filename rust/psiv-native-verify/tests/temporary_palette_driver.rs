//! The temporary-object palette driver's failures are final:
//! `tools/native/native_temporary_palette.gd`.
//!
//!     cargo test --manifest-path rust/Cargo.toml -p psiv-native-verify --test temporary_palette_driver
//!
//! The real driver runs against a stub `field.tscn` (no extension, pack or
//! ROM): a single-canvas game (no per-actor `Sprite2D` nodes) whose
//! `debug_play_state` replays a scripted CRAM and whose
//! `debug_field_palette_sprite` exposes Igglanova's full 64x32 sheet,
//! placement and unoccluded mask while uploading the composited 320x224 field
//! canvas to the viewport. Unfaulted, the driver captures `before` and
//! `during` and exits 0. Each negative control faults one validation the
//! driver makes: the copy on the build tick, line 3, a sheet pixel (alpha
//! included) or an actual viewport pixel before the first capture and while
//! line 1 cycles, duplicate matching placements, and a wrong CRAM line. Each
//! must exit nonzero, and no capture may follow the failure, so the `during`
//! capture's success exit cannot overwrite it.
//!
//! Godot comes from the repository's one resolver, `tools/godot.py` (its CLI
//! prints the pinned executable), and every Godot run takes one `godot` slot
//! through `tools/heavy_lock.py run --class godot`. Under a holder that already
//! covers it (the gate's exclusive hold, or a `godot`-class run) that request
//! is a no-op; the runs here go one at a time either way. Skipped, with the
//! reason on stderr, without the pinned Godot or `xvfb-run` (the viewport
//! capture needs a renderer), or under a holder of another class (`build`,
//! `extension`, `python`, `pack`), which reserved no Godot slot and which the
//! lock would refuse.

#[path = "support/palette_driver.rs"]
mod palette_driver;

use palette_driver::{assert_fails, harness};

const DRIVER: &str = "tools/native/native_temporary_palette.gd";
const OUTPUT_ENV: &str = "PSIV_TEMPORARY_OUTPUT";
const CAPTURE: &str = "TEMPORARY_CAPTURE";

/// The stub game. Each `debug_play_state` call is one driver tick: ticks 1-2
/// show the map's line 3 and no object; tick 3 copies line 3 and builds
/// Igglanova (copy fault: no copy); tick 4 is the first on-screen tick, the
/// `before` capture; tick 6 cycles line 1 (words 16-19), the `during` capture.
/// A fault named `PHASE-line3`, `PHASE-pixels` or `PHASE-viewport` changes
/// word 50, one opaque pixel's alpha, or one rendered viewport pixel from that
/// phase's tick on; `duplicate` reports two visible placements and
/// `wrong-line` reports CRAM line 1 instead of 3.
const STUB: &str = r#"extends Node2D

const RAMP_R := [0, 32, 65, 98, 139, 172, 205, 238]
const RAMP_G := [0, 32, 68, 101, 137, 170, 206, 238]
const RAMP_B := [0, 32, 65, 98, 139, 172, 205, 238]
const CANVAS_ORIGIN := Vector2i(320, 78)
const VP_RECT := Rect2i(150, 102, 32, 32)
const MAP_RECT := Rect2i(470, 180, 32, 32)
const REGION_RECT := Rect2i(0, 0, 32, 32)

var fault := OS.get_environment("PSIV_STUB_FAULT")
var calls := 0
var revision := 1
var words := []
var canvas_sprite: Sprite2D
var sheet_image: Image

func _ready():
    for i in 64:
        words.append(0x002 * ((i % 7) + 1))
    var camera := Camera2D.new()
    camera.position = Vector2(480, 190)
    add_child(camera)
    camera.make_current()
    canvas_sprite = Sprite2D.new()
    canvas_sprite.centered = false
    canvas_sprite.position = Vector2(CANVAS_ORIGIN)
    canvas_sprite.texture_filter = CanvasItem.TEXTURE_FILTER_NEAREST
    add_child(canvas_sprite)
    upload_canvas(false)

func word(i: int) -> int:
    return ((i & 7) << 1) | (((i >> 3) & 1) << 9) | 0x0E0

func rgba(w: int) -> Color:
    return Color8(RAMP_R[(w >> 1) & 7], RAMP_G[(w >> 5) & 7], RAMP_B[(w >> 9) & 7], 255)

func make_sheet(hole: bool) -> Image:
    var image := Image.create(64, 32, false, Image.FORMAT_RGBA8)
    for y in 32:
        for x in 64:
            var index := (x + y) % 14
            if index != 0:
                image.set_pixel(x, y, rgba(words[48 + index]))
    if hole:
        image.set_pixel(1, 0, Color8(0, 0, 0, 0))
    return image

func upload_canvas(corrupt_viewport: bool):
    var canvas := Image.create(320, 224, false, Image.FORMAT_RGBA8)
    canvas.fill(Color8(16, 24, 32, 255))
    if sheet_image != null:
        for y in REGION_RECT.size.y:
            for x in REGION_RECT.size.x:
                var px := sheet_image.get_pixel(REGION_RECT.position.x + x, REGION_RECT.position.y + y)
                if px.a8 > 0:
                    canvas.set_pixel(VP_RECT.position.x + x, VP_RECT.position.y + y, px)
        if corrupt_viewport:
            canvas.set_pixel(VP_RECT.position.x + 1, VP_RECT.position.y, Color8(238, 0, 238, 255))
    canvas_sprite.texture = ImageTexture.create_from_image(canvas)

func at(kind: String) -> bool:
    var phase := {"before": 4, "during": 6}
    for name in phase:
        if fault == name + "-" + kind and calls >= phase[name]:
            return true
    return false

func debug_field_palette_sprite(kind: String, object_id: int) -> Dictionary:
    if kind != "temporary" or object_id != 0x188:
        return {"status": "absent", "match_count": 0}
    if calls < 3 or sheet_image == null:
        return {"status": "absent", "match_count": 0}
    if fault == "duplicate":
        return {"status": "ambiguous", "match_count": 2}
    var mask := PackedByteArray()
    mask.resize(REGION_RECT.size.x * REGION_RECT.size.y)
    for y in REGION_RECT.size.y:
        for x in REGION_RECT.size.x:
            var px := sheet_image.get_pixel(REGION_RECT.position.x + x, REGION_RECT.position.y + y)
            mask[y * REGION_RECT.size.x + x] = 1 if px.a8 > 0 else 0
    return {
        "status": "found",
        "match_count": 1,
        "sheet": "temporary:0x0188:0x03a5",
        "cram_line": 1 if fault == "wrong-line" else 3,
        "live_palette": true,
        "frame": 0,
        "region_rect": REGION_RECT,
        "viewport_rect": VP_RECT,
        "map_rect": MAP_RECT,
        "sheet_image": sheet_image,
        "unoccluded_mask": mask,
    }

func debug_play_state() -> String:
    calls += 1
    if calls == 3 and fault != "copy":
        for i in range(48, 62):
            words[i] = word(i - 48)
        revision += 1
    if calls == 3:
        sheet_image = make_sheet(false)
        upload_canvas(false)
    if calls == 6:
        for i in range(16, 20):
            words[i] ^= 0x002
        revision += 1
    if at("line3") and words[50] == word(2):
        words[50] ^= 0x200
        revision += 1
    if at("pixels") and sheet_image.get_pixel(1, 0).a8 > 0:
        sheet_image = make_sheet(true)
        upload_canvas(false)
    if at("viewport"):
        upload_canvas(true)
    var objects := [{"id": 0x188}] if calls >= 3 else []
    return JSON.stringify({"temporary_objects": objects,
        "cram": {"live": true, "revision": revision, "words": words}})
"#;

#[test]
fn an_unfaulted_run_captures_both_and_succeeds() {
    let Some(harness) = harness() else { return };
    let run = harness.run("");
    let log = &run.log;
    assert_eq!(run.code, Some(0), "{log}");
    for line in [
        "TEMPORARY_BUILT tick=3",
        "TEMPORARY_CAPTURE before tick=4",
        "TEMPORARY_CAPTURE during tick=6",
    ] {
        assert!(log.contains(line), "no {line:?}\n{log}");
    }
    for label in ["before", "during"] {
        for suffix in ["sheet.png", "object.png", "viewport.png"] {
            assert!(
                run.output.join(format!("{label}-{suffix}")).is_file(),
                "{label}-{suffix}\n{log}"
            );
        }
    }
}

#[test]
fn negative_control_no_copy_on_the_build_tick() {
    assert_fails(
        "copy",
        "line 3 did not change when Igglanova was built",
        &[],
    );
}

#[test]
fn negative_control_line_3_changes_before_the_capture() {
    assert_fails("before-line3", "line 3 changed before the capture", &[]);
}

#[test]
fn negative_control_a_pixel_changes_before_the_capture() {
    assert_fails("before-pixels", "the object changed with another line", &[]);
}

#[test]
fn negative_control_line_3_changes_with_line_1() {
    assert_fails("during-line3", "line 3 changed", &["before"]);
}

#[test]
fn negative_control_a_pixel_changes_with_line_1() {
    assert_fails(
        "during-pixels",
        "the object changed with another line",
        &["before"],
    );
}

#[test]
fn negative_control_viewport_pixel_mismatches_before_capture() {
    assert_fails("before-viewport", "viewport pixel", &[]);
}

#[test]
fn negative_control_viewport_pixel_mismatches_during_cycle() {
    assert_fails("during-viewport", "viewport pixel", &["before"]);
}

#[test]
fn negative_control_ambiguous_temporary_placements() {
    assert_fails("duplicate", "multiple visible placements", &[]);
}

#[test]
fn negative_control_wrong_cram_line() {
    assert_fails(
        "wrong-line",
        "temporary object is not drawn on live CRAM line 3",
        &[],
    );
}
