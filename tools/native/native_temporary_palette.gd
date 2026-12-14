# Scene temporary object palette fixture: Cutscene_Alshline ($8005) started by
# the debug event selector. The scene loads Zema itself, copies
# PiataBasementB2_Palettes to line 3 and builds Igglanova ($188, art tile $3A5),
# whose sheet draws line 3. Zema's map update then cycles line 1 every eight
# frames while Igglanova stays on screen. No save is loaded or written; no
# input or palette mutation is performed here.
# Reads the live placed temporary object sheet, placement and occlusion mask
# from FieldCanvas via Field.debug_field_palette_sprite("temporary", 0x188) and
# verifies both the full selected sheet and the actual captured viewport pixels.
# Required: PSIV_DEBUG_EVENT=0x8005, PSIV_DEBUG_AUTOCLOSE_SCENE=1,
# PSIV_DEBUG_RETAIL_PACE=1, PSIV_DEBUG_ROUTE=1, PSIV_SAVE_DIR (empty
# directory), PSIV_TEMPORARY_OUTPUT (existing directory).
# Run through tools/godot.py run under the godot heavy-lock class.
extends SceneTree

const OBJECT_ID := 0x188
const SHEET_SIZE := Vector2i(64, 32)
# The retail surface the camera centres (`retail_surface.rs`).
const SCREEN := Vector2(320, 224)
const LINE := 3
const RAMP_R := [0, 32, 65, 98, 139, 172, 205, 238]
const RAMP_G := [0, 32, 68, 101, 137, 170, 206, 238]
const RAMP_B := [0, 32, 65, 98, 139, 172, 205, 238]

var game
var tick := 0
var output := ""
var previous: Dictionary = {}
var built: Dictionary = {}
var built_pixels := PackedByteArray()
var before: Dictionary = {}
var observing := false
# Latched by the first failure: nothing runs after it, and no later exit can
# report success over it (`quit` only requests the exit).
var failed := false

func _initialize():
    output = OS.get_environment("PSIV_TEMPORARY_OUTPUT")
    if output.is_empty() or not DirAccess.dir_exists_absolute(output):
        fail("PSIV_TEMPORARY_OUTPUT must name an existing directory")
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

# The object's live canvas placement and full 64x32 sheet from FieldCanvas.
func object_probe() -> Dictionary:
    var probe: Dictionary = game.debug_field_palette_sprite("temporary", OBJECT_ID)
    if probe.is_empty():
        fail("PSIV_DEBUG_ROUTE=1 is required for the field palette probe")
        return {}
    var status := str(probe.get("status", ""))
    if status == "absent":
        return {}
    if status == "ambiguous":
        fail("multiple visible placements match object 0x%x (%d)" % [
            OBJECT_ID, int(probe.get("match_count", 0))])
        return {}
    if status == "error":
        fail("field palette probe error: " + str(probe.get("error", "unknown")))
        return {}
    if status != "found":
        fail("unexpected field palette probe status: " + status)
        return {}
    var image = probe.get("sheet_image")
    if not (image is Image) or image.get_format() != Image.FORMAT_RGBA8:
        fail("the sheet is not the live RGBA texture")
        return {}
    if image.get_size() != SHEET_SIZE:
        fail("temporary object sheet size %s is not %s" % [image.get_size(), SHEET_SIZE])
        return {}
    var region = probe.get("region_rect")
    var vp_rect = probe.get("viewport_rect")
    var map_rect = probe.get("map_rect")
    var mask = probe.get("unoccluded_mask")
    if not (region is Rect2i) or not (vp_rect is Rect2i) or not (map_rect is Rect2i) \
            or not (mask is PackedByteArray):
        fail("field palette probe returned malformed placement metadata")
        return {}
    var sheet_bounds := Rect2i(Vector2i.ZERO, SHEET_SIZE)
    if region.size.x <= 0 or region.size.y <= 0 or not sheet_bounds.encloses(region):
        fail("temporary object region_rect %s leaves %s sheet" % [region, SHEET_SIZE])
        return {}
    if map_rect.size != region.size:
        fail("temporary object map_rect size %s disagrees with region_rect %s" % [
            map_rect.size, region.size])
        return {}
    if mask.size() != region.size.x * region.size.y:
        fail("temporary object unoccluded_mask size %d disagrees with %s frame" % [
            mask.size(), region.size])
        return {}
    return probe

func on_screen(map_rect: Rect2i) -> bool:
    var camera: Camera2D = game.get_viewport().get_camera_2d()
    if camera == null:
        return false
    var view := Rect2(camera.global_position - SCREEN / 2, SCREEN)
    return view.encloses(Rect2(map_rect))

func verify_viewport_pixels(
    label: String,
    probe: Dictionary,
    frame_image: Image,
    viewport: Image
) -> int:
    var region: Rect2i = probe.region_rect
    var map_rect: Rect2i = probe.map_rect
    var mask: PackedByteArray = probe.unoccluded_mask
    var xform: Transform2D = game.get_global_transform_with_canvas()
    var verified := 0
    for dy in region.size.y:
        for dx in region.size.x:
            if mask[dy * region.size.x + dx] == 0:
                continue
            var expected_px: Color = frame_image.get_pixel(dx, dy)
            if expected_px.a8 == 0:
                fail("unoccluded temporary pixel (%d,%d) is transparent in sheet" % [dx, dy])
                return 0
            var world_pt := Vector2(map_rect.position.x + dx + 0.5, map_rect.position.y + dy + 0.5)
            var screen_pt := xform * world_pt
            var vx := floori(screen_pt.x)
            var vy := floori(screen_pt.y)
            if vx < 0 or vy < 0 or vx >= viewport.get_width() or vy >= viewport.get_height():
                fail("temporary object viewport pixel (%d,%d) is outside the viewport" % [vx, vy])
                return 0
            var actual_px: Color = viewport.get_pixel(vx, vy)
            var expected := [expected_px.r8, expected_px.g8, expected_px.b8]
            var actual := [actual_px.r8, actual_px.g8, actual_px.b8]
            if actual != expected:
                fail("viewport pixel (%d,%d) for temporary object (%d,%d) on %s is %s, expected %s" % [
                    vx, vy, dx, dy, label, actual, expected])
                return 0
            verified += 1
    if verified == 0:
        fail("no unoccluded temporary object pixels were verified in the %s viewport" % label)
        return 0
    return verified

func _physics_process(_delta):
    if game == null or observing or failed: return false
    tick += 1
    if tick > 6000:
        fail("Igglanova was not observed through a palette change")
        return false
    var raw := str(game.debug_play_state())
    if raw.is_empty():
        fail("PSIV_DEBUG_ROUTE=1 is required for the CRAM observation")
        return false
    var state = JSON.parse_string(raw)
    var listed := false
    for object in state.get("temporary_objects", []):
        listed = listed or int(object.id) == OBJECT_ID
    var probe := object_probe() if listed else {}
    if failed:
        return false
    if not listed and not built.is_empty():
        fail("Igglanova left before the palette change was observed")
        return false
    if probe.is_empty():
        if built.is_empty():
            previous = state
        return false
    if not state.cram.live or state.cram.words.size() != 64:
        fail("no live 64-word CRAM")
        return false
    if not bool(probe.get("live_palette", false)) or int(probe.get("cram_line", -1)) != LINE:
        fail("temporary object is not drawn on live CRAM line %d" % LINE)
        return false
    var image: Image = probe.sheet_image
    var map_rect: Rect2i = probe.map_rect
    if built.is_empty():
        check_copy(state, image)
    elif not on_screen(map_rect):
        pass
    elif before.is_empty():
        if not check_unchanged(state, image, "line 3 changed before the capture"):
            return false
        before = state
        capture("before", probe, image, state)
    elif int(state.cram.revision) != int(before.cram.revision) \
            and words_of(state, 16, 32) != words_of(before, 16, 32):
        if not check_unchanged(state, image, "line 3 changed"):
            return false
        var changed := 0
        for i in range(16, 32):
            if state.cram.words[i] != before.cram.words[i]:
                changed += 1
        print("TEMPORARY_DURING line1_changed_words=%d" % changed)
        capture("during", probe, image, state)
    return false

# The copy and the build share a tick: the previous tick shows the map's
# line 3, this one the copied words, and every opaque pixel is a line-3 colour.
func check_copy(state: Dictionary, image: Image):
    if previous.is_empty():
        fail("no tick before the object")
        return
    if words_of(previous, 48, 62) == words_of(state, 48, 62):
        fail("line 3 did not change when Igglanova was built")
        return
    for span in [[0, 16], [32, 48], [62, 64]]:
        if words_of(previous, span[0], span[1]) != words_of(state, span[0], span[1]):
            fail("words %d-%d changed with the copy" % [span[0], span[1] - 1])
            return
    var live := {}
    var old := {}
    for i in range(1, 16):
        live[rgb(int(state.cram.words[LINE * 16 + i]))] = true
        old[rgb(int(previous.cram.words[LINE * 16 + i]))] = true
    if image.get_format() != Image.FORMAT_RGBA8:
        fail("the sheet is not the live RGBA texture")
        return
    var pixels := image.get_data()
    var opaque := 0
    var copied := 0
    for offset in range(0, pixels.size(), 4):
        if pixels[offset + 3] == 0:
            continue
        opaque += 1
        var colour := [pixels[offset], pixels[offset + 1], pixels[offset + 2]]
        if not live.has(colour):
            fail("pixel %d is not a line-3 colour" % (offset / 4))
            return
        if not old.has(colour):
            copied += 1
    if opaque == 0 or copied == 0:
        fail("the object shows no copied colour (%d opaque)" % opaque)
        return
    built = state
    built_pixels = pixels
    var record := {"tick": tick, "previous_cram": previous.cram, "cram": state.cram,
        "opaque": opaque, "copied_colour_pixels": copied}
    FileAccess.open(output.path_join("built.json"), FileAccess.WRITE).store_string(JSON.stringify(record))
    print("TEMPORARY_BUILT tick=%d opaque=%d copied_colour_pixels=%d" % [tick, opaque, copied])

# Line 3 and every pixel of the sheet are as they were when it was built.
func check_unchanged(state: Dictionary, image: Image, message: String) -> bool:
    if words_of(state, 48, 64) != words_of(built, 48, 64):
        fail(message)
        return false
    if image.get_data() != built_pixels:
        fail("the object changed with another line")
        return false
    return true

func capture(label: String, probe: Dictionary, image: Image, state: Dictionary):
    observing = true
    game.set_physics_process(false)
    game.set_process(false)
    var region: Rect2i = probe.region_rect
    var map_rect: Rect2i = probe.map_rect
    var vp_rect: Rect2i = probe.viewport_rect
    var frame_image: Image = image.get_region(region)
    for i in 2:
        await RenderingServer.frame_post_draw
    if failed:
        return
    var viewport: Image = root.get_texture().get_image()
    var verified := verify_viewport_pixels(label, probe, frame_image, viewport)
    if failed:
        return
    var camera: Camera2D = game.get_viewport().get_camera_2d()
    image.save_png(output.path_join(label + "-sheet.png"))
    frame_image.save_png(output.path_join(label + "-object.png"))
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
        "camera": [camera.global_position.x, camera.global_position.y],
        "verified_viewport_pixels": verified,
        "state": state,
    }
    FileAccess.open(output.path_join(label + ".json"), FileAccess.WRITE).store_string(JSON.stringify(record))
    print("TEMPORARY_CAPTURE ", label, " tick=", tick, " region=", record.region,
        " revision=", state.cram.revision, " verified_viewport_pixels=", verified)
    if label == "during":
        quit(0)
        return
    observing = false
    game.set_physics_process(true)
    game.set_process(true)
