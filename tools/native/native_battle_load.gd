# Isolated battle-entry fixtures, launched through tools/godot.py run with
# PSIV_DEBUG_EVENT or PSIV_DEBUG_ENCOUNTER_ENTRY. Checks the native stage's
# initialized presence and its framing on every load frame and at the roll.
# PSIV_LOAD_ENEMIES is the expected enabled count; PSIV_LOAD_REQUIRE_BARS=1
# additionally requires scene bars and a preceding field camera away from
# the battle origin. PSIV_LOAD_REPORT names the JSON receipt.
# A live renderer also checks every pixel. PSIV_LOAD_REQUIRE_UPLOADS=1
# makes a geometry-only run an error.
extends SceneTree

var game: Node
var tick := 0
var load_frames := 0
var saw_field_camera := false
var field_camera := Vector2.ZERO
var checked_bars := 0
var checked_uploads := 0

func _initialize():
    call_deferred("start_game")

func start_game():
    # The headless display's window can be only 64x64. Give geometry checks
    # the shipped viewport explicitly; raster parity runs separately in Xvfb.
    var viewport := SubViewport.new()
    viewport.size = Vector2i(1280, 800)
    root.add_child(viewport)
    game = load("res://field.tscn").instantiate()
    viewport.add_child(game)

func stop(reason: String):
    var report = {"pass": reason.is_empty(), "reason": reason, "tick": tick,
        "load_frames": load_frames, "checked_bars": checked_bars,
        "checked_uploads": checked_uploads,
        "preceding_field_camera_away_from_battle": saw_field_camera,
        "preceding_field_camera": [field_camera.x, field_camera.y]}
    FileAccess.open(OS.get_environment("PSIV_LOAD_REPORT"), FileAccess.WRITE).store_string(JSON.stringify(report, "  "))
    print("NATIVE BATTLE LOAD ", JSON.stringify(report))
    quit(0 if reason.is_empty() else 1)

func _physics_process(_delta):
    tick += 1
    if tick > 1200:
        stop("battle entry timed out")
        return false
    if game == null:
        return false
    var camera: Camera2D
    var plane: Sprite2D
    var bars := []
    for child in game.get_children():
        if child is Camera2D:
            camera = child
        if child is Sprite2D and child.name == "StagePlane":
            plane = child
        if child is ColorRect and child.z_index == 500 and child.visible:
            stop("unexpected world-space cinema bar")
            return false
    if camera == null or plane == null or not game.call("debug_battle_active"):
        if camera != null:
            field_camera = camera.position
            saw_field_camera = not field_camera.is_equal_approx(Vector2(160, 112))
        return false
    if not camera.position.is_equal_approx(Vector2(160, 112)):
        stop("battle camera moved away from the stage center")
        return false
    if not plane.visible or plane.centered or not plane.position.is_zero_approx() or plane.get_child_count() != 0:
        stop("unexpected display placement, visibility or attachments")
        return false
    if plane.texture == null or plane.texture.get_size() != Vector2(320, 224):
        stop("missing or wrong-sized battle texture")
        return false
    var loading: bool = game.call("debug_battle_loading")
    if DisplayServer.get_name() != "headless":
        if not game.call("debug_stage_upload_matches"):
            stop("visible battle texture differs from the prepared frame")
            return false
        checked_uploads += 1
    elif OS.get_environment("PSIV_LOAD_REQUIRE_UPLOADS") == "1":
        stop("texture verification requires a live renderer")
        return false
    var enemies: int = game.call("debug_battle_enabled_bodies")
    var expected := int(OS.get_environment("PSIV_LOAD_ENEMIES"))
    if enemies < 0 or enemies != expected:
        stop("enabled enemies: expected %d, got %d" % [expected, enemies])
        return false
    for child in camera.get_children():
        if child is ColorRect and child.z_index == 499 and child.visible:
            bars.append(child)
    if bars.size() not in [0, 4]:
        stop("incomplete or duplicated camera mask")
        return false
    if OS.get_environment("PSIV_LOAD_REQUIRE_BARS") == "1" and bars.size() != 4:
        stop("scene's four letterbox bars are missing")
        return false
    if bars.size() == 4:
        var center := camera.global_position
        var edges = [bars[0].global_position.y + bars[0].size.y, bars[1].global_position.y,
            bars[2].global_position.x + bars[2].size.x, bars[3].global_position.x]
        var wanted = [center.y - 112, center.y + 112, center.x - 160, center.x + 160]
        for index in range(4):
            if not is_equal_approx(edges[index], wanted[index]):
                stop("letterbox edge %d: expected %f, got %f" % [index, wanted[index], edges[index]])
                return false
        checked_bars += 1
    if loading:
        load_frames += 1
    elif load_frames > 0:
        if load_frames != 20:
            stop("expected 20 loading frames, got %d" % load_frames)
        elif OS.get_environment("PSIV_LOAD_REQUIRE_BARS") == "1" and not saw_field_camera:
            stop("fixture did not exercise a preceding field camera away from battle")
        else:
            stop("")
    return false
