# Generic campaign tape through the shipped Field node and ordinary actions.
# tools/verify_native_tape.py owns the isolated directories and this process.
extends SceneTree

const ACTIONS := [
    "ui_up", "ui_down", "ui_left", "ui_right",
    "ui_cancel", "ui_accept", "psiv_camp", "psiv_start",
]
const REQUIRED_CODES := [
    "STEP_FAIL", "STEP_WAIT", "STEP_TITLE_PAD", "STEP_HANDOFF",
    "STEP_CONSUMED", "STEP_FINISH", "NEXT_APPLY_PAD", "NEXT_FREEZE",
    "PROBE_TITLE_FAIL", "PROBE_TITLE_NOT_READY", "PROBE_TITLE_GAMEPLAY",
]

var feed
var codes: Dictionary = {}
var game: Node
var field_scene: PackedScene
var expected_count := 0
var consumed := 0
var failed := false
var report := {}
# Chapter checkpoints: [{frame, label, expect_save}], ascending by frame. The
# slot snapshot is compared with each saved chapter the moment the Field has
# consumed that many gameplay Session frames, inside one continuous replay.
var checkpoints: Array = []
var next_checkpoint := 0
var checkpoint_results: Array = []
var replay_started_ms := 0
var observations: Array = []
var observation_results: Array = []
var next_observation := 0
var observing := false
var pending_next_kind := 0
var pending_next_pad := 0
# Resident-memory samples (#92): every PSIV_TAPE_RSS_EVERY gameplay frames the
# process's resident memory is recorded, so a long replay shows whether memory stays flat.
var rss_every := 0
var rss_samples: Array = []
# One texture's object count, measured once by `_objects_per_texture`; the
# per-sample named-cache objects are computed from it.
var per_texture_cached := 0
# The memory bracket (#92, rust/psiv-native-verify/src/native_rss.rs): before the tape and after it,
# in this same process, the probe save in PSIV_TAPE_PROBE_SLOT is loaded
# through the title's CONTINUE, left to settle on the open field and sampled.
var probe_slot := -1
var probe_sha := ""
var probe_settle := 0
var probe_count := 0
var probe_every := 0
var probe_timeout := 0
var probe_stage := ""
var probe_entered := false
var probe_frames := 0
var probe_field_run := 0
var probe_samples: Array = []

func _initialize() -> void:
    var tape_path := OS.get_environment("PSIV_TAPE_FILE")
    report = {"tape": tape_path, "result": "running", "source_copied": false}
    if tape_path.is_empty():
        _fail("PSIV_TAPE_FILE is required")
        return
    call_deferred("_prepare_tape")

func _prepare_tape() -> void:
    var tape_path := str(report["tape"])
    # The entry point has already prepared the local extension index. Load
    # the Field resource without constructing a game before source validation.
    field_scene = load("res://field.tscn")
    if field_scene == null:
        _fail("Field scene is unavailable")
        return
    feed = ClassDB.instantiate("TapeFeed")
    if feed == null:
        _fail("TapeFeed GDExtension class is unavailable")
        return
    var raw_codes = feed.step_codes()
    if typeof(raw_codes) != TYPE_DICTIONARY:
        _fail("TapeFeed decision codes are unavailable")
        return
    codes = raw_codes
    for key in REQUIRED_CODES:
        if not codes.has(key):
            _fail("TapeFeed decision code %s is unavailable" % key)
            return
    if not feed.open_tape(tape_path):
        _fail(str(feed.last_error()))
        return
    report["start_kind"] = str(feed.start_kind())
    report["frames_declared"] = str(feed.frame_count_decimal())
    report["source_fnv_hex"] = str(feed.save_hash_hex())
    if not feed.configure_replay(
            OS.get_environment("PSIV_TAPE_STOP_AT"),
            OS.get_environment("PSIV_TAPE_DROP_AT"),
            OS.get_environment("PSIV_TAPE_REQUIRE_SAVE_SLOT")):
        _fail(str(feed.last_error()))
        return
    expected_count = int(feed.expected_frames())
    _sync_feed_report()
    if not _load_checkpoints():
        return
    if not _load_observations():
        return
    var every := OS.get_environment("PSIV_TAPE_RSS_EVERY")
    if not every.is_empty():
        if not every.is_valid_int() or int(every) < 1:
            _fail("PSIV_TAPE_RSS_EVERY must be a positive frame count")
            return
        rss_every = int(every)
    if not _load_probe():
        return
    var source_path := OS.get_environment("PSIV_TAPE_SOURCE_SAVE")
    if report["start_kind"] == "save":
        if source_path.is_empty() or not FileAccess.file_exists(source_path):
            _fail("save-start tape needs an existing source save")
            return
        var source_bytes := FileAccess.get_file_as_bytes(source_path)
        if not feed.matches_source_save(source_bytes):
            _fail(str(feed.last_error()))
            return
        report["source_hash_verified_before_copy"] = true
        var target := OS.get_environment("PSIV_SAVE_DIR").path_join("slot_1.sram")
        if FileAccess.file_exists(target):
            _fail("isolated slot already exists: " + target)
            return
        var output := FileAccess.open(target, FileAccess.WRITE)
        if output == null:
            _fail("cannot create isolated slot: " + target)
            return
        output.store_buffer(source_bytes)
        output.close()
        if FileAccess.get_file_as_bytes(target) != source_bytes:
            _fail("isolated slot differs from verified source bytes")
            return
        report["source_copied"] = true
        report["source_bytes"] = source_bytes.size()
    elif report["start_kind"] != "new-game" or not source_path.is_empty():
        _fail("tape start and source-save argument disagree")
        return
    call_deferred("_start_game")

func _load_checkpoints() -> bool:
    var path := OS.get_environment("PSIV_TAPE_CHECKPOINTS")
    if path.is_empty():
        return true
    if not FileAccess.file_exists(path):
        _fail("checkpoint list is missing: " + path)
        return false
    var parsed = JSON.parse_string(FileAccess.get_file_as_string(path))
    if typeof(parsed) != TYPE_ARRAY or parsed.is_empty():
        _fail("checkpoint list is not a non-empty JSON array")
        return false
    var previous := 0
    for entry in parsed:
        if typeof(entry) != TYPE_DICTIONARY or not entry.has("frame") \
                or not entry.has("label") or not entry.has("expect_save"):
            _fail("checkpoint entry needs frame, label and expect_save")
            return false
        var frame := int(entry["frame"])
        if frame <= previous or frame > expected_count:
            _fail("checkpoint %s frame %d is not ascending within the tape" % [entry["label"], frame])
            return false
        if not FileAccess.file_exists(str(entry["expect_save"])):
            _fail("checkpoint %s save is missing: %s" % [entry["label"], entry["expect_save"]])
            return false
        previous = frame
        checkpoints.append({"frame": frame, "label": str(entry["label"]),
                "expect_save": str(entry["expect_save"])})
    report["checkpoints_declared"] = checkpoints.size()
    return true

# The Python entry point validates this schema and snapshots the request file.
# Repeat boundary validation here so a direct driver invocation cannot silently
# skip a request outside the replay prefix.
func _load_observations() -> bool:
    var path := OS.get_environment("PSIV_TAPE_OBSERVATIONS")
    if path.is_empty():
        return true
    var parsed = JSON.parse_string(FileAccess.get_file_as_string(path))
    if typeof(parsed) != TYPE_ARRAY or parsed.is_empty():
        _fail("observations must be a non-empty array")
        return false
    var previous := 0
    var labels := {}
    var safe_label := RegEx.new()
    safe_label.compile("^[A-Za-z0-9_-]+$")
    for point in parsed:
        if typeof(point) != TYPE_DICTIONARY or not point.has("frame") or not point.has("label"):
            _fail("observation needs frame and label")
            return false
        if typeof(point["frame"]) not in [TYPE_INT, TYPE_FLOAT] or float(point["frame"]) != floor(float(point["frame"])) \
                or typeof(point["label"]) != TYPE_STRING or safe_label.search(point["label"]) == null \
                or typeof(point.get("capture", false)) != TYPE_BOOL:
            _fail("observation needs an integer frame, a safe label and a boolean capture")
            return false
        for key in point:
            if key not in ["frame", "label", "capture"]:
                _fail("unknown observation field: " + str(key))
                return false
        var frame := int(point["frame"])
        var label := str(point["label"])
        if frame < 1 or frame < previous or frame > expected_count or labels.has(label):
            _fail("observation frames must ascend within the replay and labels must be unique")
            return false
        previous = frame
        labels[label] = true
        observations.append(point)
    return true

func _load_probe() -> bool:
    var slot := OS.get_environment("PSIV_TAPE_PROBE_SLOT")
    if slot.is_empty():
        return true
    if report["start_kind"] != "new-game":
        _fail("memory probes need a new-game tape")
        return false
    probe_slot = int(slot)
    probe_sha = OS.get_environment("PSIV_TAPE_PROBE_SHA256")
    probe_settle = int(OS.get_environment("PSIV_TAPE_PROBE_SETTLE"))
    probe_count = int(OS.get_environment("PSIV_TAPE_PROBE_SAMPLES"))
    probe_every = int(OS.get_environment("PSIV_TAPE_PROBE_EVERY"))
    probe_timeout = int(OS.get_environment("PSIV_TAPE_PROBE_TIMEOUT"))
    if probe_slot < 0 or probe_slot > 2 or probe_sha.is_empty() or probe_settle < 1 \
            or probe_count < 1 or probe_every < 1 or probe_timeout < 1:
        _fail("memory probe settings are incomplete")
        return false
    if not _probe_save_intact():
        return false
    report["rss_probes"] = {}
    probe_stage = "start"
    return true

# Before the end probe: the run's camp SAVE wrote the probe slot, so its file
# moves aside (PSIV_TAPE_PROBE_RUN_SLOT, read by the verifier) and the probe
# save, read from its source and never written there, goes back in.
func _restore_probe_save() -> bool:
    var dir := OS.get_environment("PSIV_SAVE_DIR")
    var slot_path := dir.path_join("slot_%d.sram" % [probe_slot + 1])
    if FileAccess.file_exists(slot_path):
        var run_bytes := FileAccess.get_file_as_bytes(slot_path)
        var kept := FileAccess.open(dir.path_join(OS.get_environment("PSIV_TAPE_PROBE_RUN_SLOT")), FileAccess.WRITE)
        if kept == null:
            _fail("cannot keep the run's own slot file before the end probe")
            return false
        kept.store_buffer(run_bytes)
        kept.close()
    var probe_bytes := FileAccess.get_file_as_bytes(OS.get_environment("PSIV_TAPE_PROBE_SAVE"))
    if _sha256_hex(probe_bytes) != probe_sha:
        _fail("memory probe source save changed during the run")
        return false
    var output := FileAccess.open(slot_path, FileAccess.WRITE)
    if output == null:
        _fail("cannot put the probe save back in its slot")
        return false
    output.store_buffer(probe_bytes)
    output.close()
    return _probe_save_intact()

# The probe slot must hold the bytes the verifier copied, so both probes load
# the same game.
func _probe_save_intact() -> bool:
    var path := OS.get_environment("PSIV_SAVE_DIR").path_join("slot_%d.sram" % [probe_slot + 1])
    if not FileAccess.file_exists(path) \
            or _sha256_hex(FileAccess.get_file_as_bytes(path)) != probe_sha:
        _fail("memory probe save %s is missing or changed" % path)
        return false
    return true

# One frame of a probe: the title to CONTINUE the probe slot, then the field.
func _drive_probe() -> void:
    var title_pad := int(feed.step_probe_title(game, probe_slot))
    if title_pad == int(codes["PROBE_TITLE_NOT_READY"]):
        return
    if title_pad == int(codes["PROBE_TITLE_FAIL"]):
        var err := str(feed.last_error())
        _fail("%s memory probe: %s" % [probe_stage, err if not err.is_empty() else "title probe failed"])
        return
    if title_pad >= 0:
        _apply_pad(title_pad)
        return
    if title_pad != int(codes["PROBE_TITLE_GAMEPLAY"]):
        _fail("%s memory probe: unexpected title decision %d" % [probe_stage, title_pad])
        return
    _apply_pad(0)
    if not probe_entered:
        probe_entered = true
        probe_frames = 0
        probe_field_run = 0
        probe_samples = []
    probe_frames += 1
    if str(game.debug_session_activity()) == "field":
        probe_field_run += 1
    else:
        probe_field_run = 0
        probe_samples = []
    if probe_field_run > probe_settle and (probe_field_run - probe_settle) % probe_every == 0:
        var state = JSON.parse_string(str(game.debug_play_state()))
        probe_samples.append({"frame": probe_frames, "rss_kb": _rss_kb(),
                "static_kb": int(Performance.get_monitor(Performance.MEMORY_STATIC)) / 1024,
                "static_available": OS.is_debug_build(),
                "objects": int(Performance.get_monitor(Performance.OBJECT_COUNT)),
                "nodes": int(Performance.get_monitor(Performance.OBJECT_NODE_COUNT)),
                "orphan_nodes": int(Performance.get_monitor(Performance.OBJECT_ORPHAN_NODE_COUNT)),
                # The shell's named caches and pools (named_caches.rs), so
                # the bracket separates bounded first-use growth from a leak.
                "caches": JSON.parse_string(str(game.debug_named_caches())),
                "activity": "field", "map": int(state["map"]) if typeof(state) == TYPE_DICTIONARY else -1})
        _add_rust_heap(probe_samples[probe_samples.size() - 1])
        if probe_samples.size() >= probe_count:
            _finish_probe()
            return
    if probe_frames >= probe_timeout:
        report["rss_probes"][probe_stage] = {"settled": false, "frames_waited": probe_frames,
                "reason": "no %d field frames plus %d samples within %d frames" % [probe_settle, probe_count, probe_timeout]}
        _fail("%s memory probe did not settle on the open field within %d frames" % [probe_stage, probe_timeout])

# How many Godot objects one texture is in this engine: a headless engine's
# dummy renderer keeps each texture's image as a second object. Measured, not
# assumed, by making one and counting.
func _objects_per_texture() -> int:
    var before := int(Performance.get_monitor(Performance.OBJECT_COUNT))
    var image := Image.create(1, 1, false, Image.FORMAT_RGBA8)
    var texture := ImageTexture.create_from_image(image)
    image = null
    var per_texture := int(Performance.get_monitor(Performance.OBJECT_COUNT)) - before
    texture = null
    return per_texture

# The shell's named caches and pools, as Godot objects and bytes: each cache's
# textures (one object each in this engine) plus its nodes and other objects.
# The verdict subtracts both from every sample, as the bracket probes do, so a
# cache filling on first use is not read as a leak. Empty when the accessor is
# unavailable; that fails the verdict on the probe, not silently here.
func _cache_totals() -> Dictionary:
    if per_texture_cached <= 0:
        per_texture_cached = _objects_per_texture()
    var caches = JSON.parse_string(str(game.debug_named_caches()))
    if typeof(caches) != TYPE_DICTIONARY:
        return {}
    var objects := 0
    var bytes := 0
    for cache in caches.values():
        if typeof(cache) != TYPE_DICTIONARY:
            return {}
        objects += int(cache.get("textures", 0)) * per_texture_cached \
                + int(cache.get("nodes", 0)) + int(cache.get("other_objects", 0))
        bytes += int(cache.get("bytes", 0))
    return {"objects": objects, "bytes": bytes, "per_texture": per_texture_cached}

# The extension's counted heap (rust_heap.rs): live bytes, live allocations,
# allocations ever made. Left out when the accessor is unavailable, which
# fails the verdict.
func _add_rust_heap(sample: Dictionary) -> void:
    var heap: PackedInt64Array = game.debug_rust_heap()
    if heap.size() == 3:
        sample["rust_live_bytes"] = int(heap[0])
        sample["rust_live_allocations"] = int(heap[1])
        sample["rust_allocations"] = int(heap[2])

# The orphan-node monitor must be alive for "no orphan" to mean anything: one
# unparented node must raise it by one.
func _orphan_monitor_moves() -> bool:
    var before := int(Performance.get_monitor(Performance.OBJECT_ORPHAN_NODE_COUNT))
    var node := Node.new()
    var moved := int(Performance.get_monitor(Performance.OBJECT_ORPHAN_NODE_COUNT)) == before + 1
    node.free()
    return moved

func _finish_probe() -> void:
    report["rss_probes"][probe_stage] = {"settled": true, "frames_waited": probe_frames,
            "settle_frames": probe_settle, "samples": probe_samples,
            "objects_per_texture": _objects_per_texture(),
            "orphan_monitor_available": OS.is_debug_build(),
            "orphan_monitor_alive": _orphan_monitor_moves()}
    print("native-tape: %s memory probe settled after %d frames" % [probe_stage, probe_frames])
    probe_entered = false
    feed.reset_probe_title()
    if probe_stage == "end":
        probe_stage = ""
        _pass()
        return
    probe_stage = ""
    if not game.debug_return_to_title():
        _fail("the title did not come back after the start memory probe")

func _start_game() -> void:
    if failed:
        return
    game = field_scene.instantiate()
    root.add_child(game)
    current_scene = game
    if rss_every > 0 and _rss_kb() <= 0:
        _fail("resident memory is unavailable from the extension bridge")

func _physics_process(_delta: float) -> bool:
    if failed or game == null or observing:
        return false
    if probe_stage != "":
        _drive_probe()
        return false
    var step: PackedInt64Array = feed.step_boundary(game)
    var kind := int(step[0]) if step.size() == 4 else int(codes["STEP_FAIL"])
    if kind == int(codes["STEP_FAIL"]):
        var err := str(feed.last_error())
        _fail(err if not err.is_empty() else "native tape boundary step failed")
        return false
    if kind == int(codes["STEP_WAIT"]):
        return false
    if kind == int(codes["STEP_TITLE_PAD"]):
        _apply_pad(int(step[1]))
        return false
    if kind == int(codes["STEP_HANDOFF"]):
        replay_started_ms = Time.get_ticks_msec()
        _apply_next(int(step[1]), int(step[2]))
        return false
    if kind == int(codes["STEP_CONSUMED"]):
        consumed = int(step[1])
        if consumed % 5000 == 0:
            print("native-tape: consumed %d/%d gameplay frames" % [consumed, expected_count])
        if rss_every > 0 and consumed % rss_every == 0:
            _sample_rss()
        if not _check_checkpoint():
            return false
        if next_observation < observations.size() and int(observations[next_observation]["frame"]) == consumed:
            observing = true
            pending_next_kind = int(step[2])
            pending_next_pad = int(step[3])
            game.set_physics_process(false)
            _observe.call_deferred()
            return false
        _apply_next(int(step[2]), int(step[3]))
        return false
    if kind == int(codes["STEP_FINISH"]):
        _finish()
        return false
    _fail("unexpected tape sequencer decision: %d" % kind)
    return false

func _apply_next(next_kind: int, next_pad: int) -> void:
    if next_kind == int(codes["NEXT_FREEZE"]):
        _freeze_at_end()
    elif next_kind == int(codes["NEXT_APPLY_PAD"]):
        _apply_pad(next_pad)
    else:
        _fail("unexpected tape next decision: %d" % next_kind)

# Stop only the Field's physics callback; no neutral pad or Session tick is
# inserted. Drawing finishes while the Session remains at the requested frame.
func _observe() -> void:
    var render := false
    var index := next_observation
    while index < observations.size() and int(observations[index]["frame"]) == consumed:
        render = render or bool(observations[index].get("capture", false))
        index += 1
    if render:
        await RenderingServer.frame_post_draw
    if not feed.verify_paused(game):
        var err := str(feed.last_error())
        _fail(err if not err.is_empty() else "native tape pause check failed")
        return
    while next_observation < observations.size() and int(observations[next_observation]["frame"]) == consumed:
        var point: Dictionary = observations[next_observation]
        var state = JSON.parse_string(str(game.debug_play_state()))
        if typeof(state) != TYPE_DICTIONARY or not state.has("map") or not state.has("cell"):
            _fail("frame-addressed state probe unavailable")
            return
        var result := {"label": point["label"], "frame": consumed, "state": state}
        if point.get("capture", false):
            var path := OS.get_environment("PSIV_TAPE_OBSERVATION_DIR").path_join(str(point["label"]) + ".png")
            var image := game.get_viewport().get_texture().get_image()
            if image == null or image.save_png(path) != OK:
                _fail("frame-addressed rendered capture failed")
                return
            result["capture"] = path
            result["capture_file_sha256"] = _sha256_hex(FileAccess.get_file_as_bytes(path))
        observation_results.append(result)
        next_observation += 1
    report["observations"] = observation_results
    _write_report()
    observing = false
    if pending_next_kind == int(codes["NEXT_FREEZE"]):
        _freeze_at_end()
    elif pending_next_kind == int(codes["NEXT_APPLY_PAD"]):
        game.set_physics_process(true)
        _apply_pad(pending_next_pad)
    else:
        _fail("unexpected tape next decision: %d" % pending_next_kind)

func _check_checkpoint() -> bool:
    if next_checkpoint >= checkpoints.size() or consumed != int(checkpoints[next_checkpoint]["frame"]):
        return true
    var point: Dictionary = checkpoints[next_checkpoint]
    var snapshot: PackedByteArray = game.debug_slot_bytes(0)
    var expected := FileAccess.get_file_as_bytes(str(point["expect_save"]))
    var result := {"label": point["label"], "frame": consumed,
            "elapsed_ms": Time.get_ticks_msec() - replay_started_ms,
            "snapshot_bytes": snapshot.size(), "expected_bytes": expected.size(),
            "snapshot_sha256": _sha256_hex(snapshot), "match": snapshot == expected}
    checkpoint_results.append(result)
    report["checkpoints"] = checkpoint_results
    next_checkpoint += 1
    if snapshot != expected:
        var first := 0
        while first < min(snapshot.size(), expected.size()) and snapshot[first] == expected[first]:
            first += 1
        result["first_differing_byte"] = first
        var dump := OS.get_environment("PSIV_TAPE_SNAPSHOT_OUT") + ".divergence-" + str(point["label"])
        var output := FileAccess.open(dump, FileAccess.WRITE)
        if output != null:
            output.store_buffer(snapshot)
            output.close()
            result["divergent_snapshot"] = dump
        _fail("chapter %s: native slot bytes differ from the chapter save at frame %d (first differing byte %d)" % [point["label"], consumed, first])
        return false
    print("native-tape: chapter %s matches at frame %d (%d ms)" % [point["label"], consumed, result["elapsed_ms"]])
    _write_report()
    return true

func _sample_rss() -> void:
    # Counted Rust bytes and Godot object counters establish ownership.
    # Static bytes are available only under a debug engine; RSS is always a
    # diagnostic because system allocators retain freed pages.
    var sample := {"frame": consumed,
            "elapsed_ms": Time.get_ticks_msec() - replay_started_ms, "rss_kb": _rss_kb(),
            "static_kb": int(Performance.get_monitor(Performance.MEMORY_STATIC)) / 1024,
                "static_available": OS.is_debug_build(),
            "objects": int(Performance.get_monitor(Performance.OBJECT_COUNT)),
            "resources": int(Performance.get_monitor(Performance.OBJECT_RESOURCE_COUNT)),
            "nodes": int(Performance.get_monitor(Performance.OBJECT_NODE_COUNT)),
            "orphan_nodes": int(Performance.get_monitor(Performance.OBJECT_ORPHAN_NODE_COUNT))}
    _add_rust_heap(sample)
    var caches := _cache_totals()
    if not caches.is_empty():
        sample["cache_objects"] = caches["objects"]
        sample["cache_bytes"] = caches["bytes"]
        sample["cache_per_texture"] = caches["per_texture"]
    var state = JSON.parse_string(str(game.debug_play_state()))
    if typeof(state) == TYPE_DICTIONARY and state.has("map") and state["map"] != null:
        sample["map"] = int(state["map"])
    # What owns the session (`Session::activity`): the verdict compares Godot's
    # memory only between samples taken on the open field (#92, #139).
    var activity := str(game.debug_session_activity())
    if not activity.is_empty():
        sample["activity"] = activity
    rss_samples.append(sample)
    report["rss_samples"] = rss_samples

# The extension owns the per-OS RSS API; <=0 is an unreadable sample.
func _rss_kb() -> int:
    return int(game.resident_memory_kb()) if game != null else -1

func _sha256_hex(bytes: PackedByteArray) -> String:
    var context := HashingContext.new()
    context.start(HashingContext.HASH_SHA256)
    context.update(bytes)
    return context.finish().hex_encode()

func _apply_pad(value: int) -> void:
    for bit in range(ACTIONS.size()):
        if value & (1 << bit):
            Input.action_press(ACTIONS[bit])
        else:
            Input.action_release(ACTIONS[bit])

func _freeze_at_end() -> void:
    game.set_physics_process(false)
    _apply_pad(0)
    report["frames_consumed"] = consumed

func _finish() -> void:
    if next_observation != observations.size():
        _fail("replay ended before all frame-addressed observations")
        return
    if next_checkpoint != checkpoints.size():
        _fail("replay ended before checkpoint %s" % checkpoints[next_checkpoint]["label"])
        return
    _sync_feed_report()
    var snapshot: PackedByteArray = game.debug_slot_bytes(0)
    if snapshot.is_empty():
        _fail("read-only slot snapshot is unavailable")
        return
    var snapshot_path := OS.get_environment("PSIV_TAPE_SNAPSHOT_OUT")
    var output := FileAccess.open(snapshot_path, FileAccess.WRITE)
    if output == null:
        _fail("cannot write isolated snapshot: " + snapshot_path)
        return
    output.store_buffer(snapshot)
    output.close()
    report["snapshot_bytes"] = snapshot.size()
    var expected_path := OS.get_environment("PSIV_TAPE_EXPECT_SAVE")
    if not expected_path.is_empty():
        if not FileAccess.file_exists(expected_path):
            _fail("expected chapter save is missing")
            return
        if snapshot != FileAccess.get_file_as_bytes(expected_path):
            _fail("native slot bytes differ from expected chapter save")
            return
        report["snapshot_matches_chapter"] = true
    var state = JSON.parse_string(str(game.debug_play_state()))
    if typeof(state) != TYPE_DICTIONARY:
        _fail("endpoint read-only state probe is unavailable")
        return
    report["endpoint"] = {"map": state["map"], "cell": state["cell"], "title": state["title"], "scene": state["scene"]}
    var expected_map := OS.get_environment("PSIV_TAPE_EXPECT_MAP")
    if not expected_map.is_empty() and int(expected_map) != int(state["map"]):
        _fail("endpoint map mismatch: expected %s, got %s" % [expected_map, state["map"]])
        return
    var expected_cell := OS.get_environment("PSIV_TAPE_EXPECT_CELL")
    if not expected_cell.is_empty():
        var parts := expected_cell.split(",")
        var actual: Array = state["cell"]
        if parts.size() != 2 or actual.size() != 2 or \
                int(parts[0]) != int(actual[0]) or int(parts[1]) != int(actual[1]):
            _fail("endpoint cell mismatch: expected %s, got %s" % [expected_cell, actual])
            return
    var capture := OS.get_environment("PSIV_TAPE_CAPTURE")
    if not capture.is_empty():
        var image := game.get_viewport().get_texture().get_image()
        if image == null or image.save_png(capture) != OK:
            _fail("selected rendered capture failed")
            return
        report["capture"] = capture
    report["endpoint_line"] = "map %s cell %s" % [state["map"], state["cell"]]
    if probe_slot >= 0:
        # The end probe: the same save, through the same title, in this process.
        if not _restore_probe_save():
            return
        game.set_physics_process(true)
        if not game.debug_return_to_title():
            _fail("the title did not come back for the end memory probe")
            return
        probe_stage = "end"
        return
    _pass()

func _pass() -> void:
    report["result"] = "pass"
    _write_report()
    print("native-tape: PASS %d pads; %s" % [consumed, report["endpoint_line"]])
    quit(0)

func _fail(message: String) -> void:
    if failed:
        return
    failed = true
    if game != null:
        game.set_physics_process(false)
    _apply_pad(0)
    report["result"] = "fail"
    report["error"] = message
    report["frames_consumed"] = consumed
    _write_report()
    push_error("native-tape: " + message)
    quit(1)

func _sync_feed_report() -> void:
    if feed == null:
        return
    var fields: Dictionary = feed.report_fields()
    for key in fields:
        report[key] = fields[key]

func _write_report() -> void:
    _sync_feed_report()
    var path := OS.get_environment("PSIV_TAPE_REPORT")
    if path.is_empty():
        return
    var output := FileAccess.open(path, FileAccess.WRITE)
    if output != null:
        output.store_string(JSON.stringify(report, "  ") + "\n")
        output.close()
