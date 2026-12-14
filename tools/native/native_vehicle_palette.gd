# Isolated rendering fixture: Anger Tower's existing $99 session, with the
# debug vehicle selector mounting a Land Rover on a map it cannot normally enter.
# No save is loaded or written. No input or palette mutation is performed here.
# Reads the live placed vehicle sheet, placement and occlusion mask from
# FieldCanvas via Field.debug_field_palette_sprite("vehicle", -1) and verifies
# both the full selected sheet and the actual captured viewport pixels.
# Required: PSIV_DEBUG_EVENT=0x99, PSIV_DEBUG_VEHICLE_INDEX=1,
# PSIV_DEBUG_AUTOCLOSE_SCENE=1, PSIV_DEBUG_RETAIL_PACE=1, PSIV_DEBUG_ROUTE=1,
# PSIV_SAVE_DIR (empty directory), PSIV_VEHICLE_OUTPUT (existing directory).
# Run through tools/godot.py run under the godot heavy-lock class.
extends SceneTree

# The retail surface the camera centres (`retail_surface.rs`).
const SCREEN := Vector2(320, 224)
const LINE := 3
const RAMP_R := [0, 32, 65, 98, 139, 172, 205, 238]
const RAMP_G := [0, 32, 68, 101, 137, 170, 206, 238]
const RAMP_B := [0, 32, 65, 98, 139, 172, 205, 238]
# Retail dialogue boxes (`dialogue/window.json`), excluded from viewport pixel
# comparison only while `state.dialogue` is open on the `before` capture.
const DIALOGUE_TEXT_RECT := Rect2(24, 160, 272, 48)
const DIALOGUE_PORTRAIT_RECT := Rect2(40, 104, 48, 48)

var game
var tick := 0
var initial := PackedByteArray()
var changes := 0
var output := ""
var observing := false
# Latched by the first failure: nothing runs after it, and no later exit can
# report success over it (`quit` only requests the exit).
var failed := false
var before_state: Dictionary = {}
var before_probe: Dictionary = {}
var before_viewport_samples: Dictionary = {}

func _initialize():
    output = OS.get_environment("PSIV_VEHICLE_OUTPUT")
    if output.is_empty() or not DirAccess.dir_exists_absolute(output):
        fail("PSIV_VEHICLE_OUTPUT must name an existing directory")
        return
    call_deferred("start_game")

func start_game():
    game = load("res://field.tscn").instantiate()
    root.add_child(game)
    current_scene = game
    if not game.has_method("debug_field_palette_sprite"):
        fail("field scene does not expose debug_field_palette_sprite")
        return

func fail(message: String):
    if failed:
        return
    failed = true
    push_error(message)
    quit(1)

func words_of(state: Dictionary, from: int, to: int) -> Array:
    return state.cram.words.slice(from, to)

func rgb(word: int) -> Array:
    return [RAMP_R[(word >> 1) & 7], RAMP_G[(word >> 5) & 7], RAMP_B[(word >> 9) & 7]]

func vehicle_probe() -> Dictionary:
    var probe: Dictionary = game.debug_field_palette_sprite("vehicle", -1)
    if probe.is_empty():
        fail("PSIV_DEBUG_ROUTE=1 is required for the field palette probe")
        return {}
    var status := str(probe.get("status", ""))
    if status == "absent":
        return {}
    if status == "ambiguous":
        fail("multiple visible vehicle placements (%d)" % int(probe.get("match_count", 0)))
        return {}
    if status == "error":
        fail("field palette probe error: " + str(probe.get("error", "unknown")))
        return {}
    if status != "found":
        fail("unexpected field palette probe status: " + status)
        return {}
    var image = probe.get("sheet_image")
    if not (image is Image) or image.get_format() != Image.FORMAT_RGBA8:
        fail("the vehicle sheet is not the live RGBA texture")
        return {}
    if image.get_width() <= 0 or image.get_height() <= 0:
        fail("vehicle sheet has empty dimensions")
        return {}
    var region = probe.get("region_rect")
    var vp_rect = probe.get("viewport_rect")
    var map_rect = probe.get("map_rect")
    var mask = probe.get("unoccluded_mask")
    if not (region is Rect2i) or not (vp_rect is Rect2i) or not (map_rect is Rect2i) \
            or not (mask is PackedByteArray):
        fail("field palette probe returned malformed placement metadata")
        return {}
    var sheet_bounds := Rect2i(0, 0, image.get_width(), image.get_height())
    if region.size.x <= 0 or region.size.y <= 0 or not sheet_bounds.encloses(region):
        fail("vehicle region_rect %s leaves %s sheet" % [region, sheet_bounds.size])
        return {}
    if map_rect.size != region.size:
        fail("vehicle map_rect size %s disagrees with region_rect %s" % [map_rect.size, region.size])
        return {}
    if mask.size() != region.size.x * region.size.y:
        fail("vehicle unoccluded_mask size %d disagrees with %s frame" % [mask.size(), region.size])
        return {}
    return probe

func on_screen(map_rect: Rect2i) -> bool:
    var camera: Camera2D = game.get_viewport().get_camera_2d()
    if camera == null:
        return false
    var view := Rect2(camera.global_position - SCREEN / 2, SCREEN)
    return view.encloses(Rect2(map_rect))

func check_sheet_line(state: Dictionary, probe: Dictionary, image: Image) -> bool:
    if not bool(probe.get("live_palette", false)) or int(probe.get("cram_line", -1)) != LINE:
        fail("vehicle is not drawn on live CRAM line %d" % LINE)
        return false
    var live := {}
    for i in range(1, 16):
        live[rgb(int(state.cram.words[LINE * 16 + i]))] = true
    var pixels := image.get_data()
    var opaque := 0
    for offset in range(0, pixels.size(), 4):
        if pixels[offset + 3] == 0:
            continue
        opaque += 1
        var colour := [pixels[offset], pixels[offset + 1], pixels[offset + 2]]
        if not live.has(colour):
            fail("vehicle sheet pixel %d is not a line-%d colour" % [offset / 4, LINE])
            return false
    if opaque == 0:
        fail("vehicle sheet has no opaque pixels")
        return false
    return true

func verify_viewport_pixels(
    label: String,
    probe: Dictionary,
    frame_image: Image,
    viewport: Image,
    state: Dictionary
) -> Dictionary:
    var camera: Camera2D = game.get_viewport().get_camera_2d()
    if camera == null:
        fail("no active Camera2D for viewport verification")
        return {}
    var region: Rect2i = probe.region_rect
    var map_rect: Rect2i = probe.map_rect
    var mask: PackedByteArray = probe.unoccluded_mask
    var xform: Transform2D = game.get_global_transform_with_canvas()
    var screen_origin: Vector2 = camera.global_position - SCREEN / 2
    var dialogue_open: bool = bool(state.get("dialogue", false))
    var samples := {}
    for dy in region.size.y:
        for dx in region.size.x:
            if mask[dy * region.size.x + dx] == 0:
                continue
            if dialogue_open:
                var sp := Vector2(map_rect.position.x + dx, map_rect.position.y + dy) - screen_origin
                if DIALOGUE_TEXT_RECT.has_point(sp) or DIALOGUE_PORTRAIT_RECT.has_point(sp):
                    continue
            var expected_px: Color = frame_image.get_pixel(dx, dy)
            if expected_px.a8 == 0:
                fail("unoccluded vehicle pixel (%d,%d) is transparent in sheet" % [dx, dy])
                return {}
            var world_pt := Vector2(map_rect.position.x + dx + 0.5, map_rect.position.y + dy + 0.5)
            var screen_pt := xform * world_pt
            var vx := floori(screen_pt.x)
            var vy := floori(screen_pt.y)
            if vx < 0 or vy < 0 or vx >= viewport.get_width() or vy >= viewport.get_height():
                fail("vehicle viewport pixel (%d,%d) is outside the viewport" % [vx, vy])
                return {}
            var actual_px: Color = viewport.get_pixel(vx, vy)
            var expected := [expected_px.r8, expected_px.g8, expected_px.b8]
            var actual := [actual_px.r8, actual_px.g8, actual_px.b8]
            if actual != expected:
                fail("viewport pixel (%d,%d) for vehicle (%d,%d) on %s is %s, expected %s" % [
                    vx, vy, dx, dy, label, actual, expected])
                return {}
            samples[Vector2i(dx, dy)] = actual
    if samples.is_empty():
        fail("no unoccluded vehicle pixels were verified in the %s viewport" % label)
        return {}
    return samples

func _physics_process(_delta):
    if game == null or observing or failed: return false
    tick += 1
    if tick > 900:
        fail("vehicle palette did not change")
        return false
    if tick < 60:
        return false
    var probe := vehicle_probe()
    if failed or probe.is_empty():
        return false
    if not on_screen(probe.map_rect):
        return false
    var image: Image = probe.sheet_image
    var pixels := image.get_data()
    if initial.is_empty():
        initial = pixels.duplicate()
        capture("before", probe)
    elif pixels != initial:
        changes += 1
        if changes == 12:
            capture("during", probe)
    return false

func capture(label: String, probe: Dictionary):
    observing = true
    game.set_physics_process(false)
    game.set_process(false)
    var image: Image = probe.sheet_image
    var raw := str(game.debug_play_state())
    if raw.is_empty():
        fail("PSIV_DEBUG_ROUTE=1 is required for the CRAM observation")
        return
    var state = JSON.parse_string(raw)
    if not state.cram.live or state.cram.words.size() != 64:
        fail("fixture has no live 64-word CRAM")
        return
    if not check_sheet_line(state, probe, image):
        return
    if label == "before":
        before_state = state
        before_probe = probe
    else:
        if words_of(before_state, 32, 48) != words_of(state, 32, 48):
            fail("held line 2 changed")
            return
        if words_of(before_state, 48, 64) == words_of(state, 48, 64):
            fail("vehicle line 3 did not change")
            return
        var after := image.get_data()
        if after.size() != initial.size():
            fail("vehicle sheet size changed")
            return
        for offset in range(3, initial.size(), 4):
            if initial[offset] != after[offset]:
                fail("vehicle sheet transparency changed")
                return
        if before_state.cell != state.cell:
            fail("fixture moved during the palette change")
            return
        if before_probe.map_rect != probe.map_rect:
            fail("vehicle placement moved during the palette change")
            return
        if str(before_probe.sheet) != str(probe.sheet):
            fail("vehicle sheet changed during the palette change")
            return
    var region: Rect2i = probe.region_rect
    var map_rect: Rect2i = probe.map_rect
    var vp_rect: Rect2i = probe.viewport_rect
    var frame_image: Image = image.get_region(region)
    for i in 2:
        await RenderingServer.frame_post_draw
    if failed:
        return
    var viewport: Image = root.get_texture().get_image()
    var samples := verify_viewport_pixels(label, probe, frame_image, viewport, state)
    if failed:
        return
    var changed_vp := 0
    if label == "before":
        before_viewport_samples = samples
    else:
        for key in before_viewport_samples:
            if samples.has(key) and samples[key] != before_viewport_samples[key]:
                changed_vp += 1
        if changed_vp == 0:
            fail("captured viewport vehicle pixels did not change with line 3")
            return
    image.save_png(output.path_join(label + "-sheet.png"))
    frame_image.save_png(output.path_join(label + "-vehicle.png"))
    viewport.save_png(output.path_join(label + "-viewport.png"))
    var record := {
        "tick": tick,
        "sheet": str(probe.sheet),
        "cram_line": int(probe.cram_line),
        "frame": int(probe.frame),
        "region": [region.position.x, region.position.y, region.size.x, region.size.y],
        "viewport_rect": [vp_rect.position.x, vp_rect.position.y, vp_rect.size.x, vp_rect.size.y],
        "map_rect": [map_rect.position.x, map_rect.position.y, map_rect.size.x, map_rect.size.y],
        "position": [map_rect.position.x, map_rect.position.y],
        "visible": true,
        "verified_viewport_pixels": samples.size(),
        "changed_viewport_pixels": changed_vp,
        "state": state,
    }
    FileAccess.open(output.path_join(label + ".json"), FileAccess.WRITE).store_string(JSON.stringify(record))
    print("VEHICLE_CAPTURE ", label, " ", JSON.stringify(record))
    if label == "during":
        quit(0)
        return
    game.set_physics_process(true)
    game.set_process(true)
    observing = false
