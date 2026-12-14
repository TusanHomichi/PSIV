{
  # `nix develop` for the development shell (docs/DEVELOPMENT.md#current-environment),
  # or direnv through `.envrc`; `nix flake check` for the part of the gate that
  # needs no local inputs, which is what CI runs (.github/workflows/flake.yml).
  # Versions keep their one owner: rust-toolchain.toml pins Rust, and the Godot
  # below is the official build of the version .godot-version pins.
  description = "PSIV";

  # Pinned by commit, so Renovate moves it with the workflows' pins on burrow
  # (burrow's templates/project/flake.nix).
  inputs.burrow.url = "git+https://github.com/FieldmouseWorks/burrow?ref=main&rev=18976c2adc38f19315d91b9f0113b35eecd9c075";
  # PSIV's Rust pin needs a newer manifest than burrow's own lock provides.
  # Own the revision here so lock maintenance cannot restore that older input.
  inputs.burrow.inputs.rust-overlay.url = "git+https://github.com/oxalica/rust-overlay?rev=0e754f122e4ba67a11066ca5e6c469e421a083cc&shallow=1";
  inputs.burrow.inputs.rust-overlay.inputs.nixpkgs.follows = "burrow/nixpkgs";

  outputs = { self, burrow }:
    let
      lib = burrow.inputs.nixpkgs.lib;

      # Read as tools/godot.py reads it: the one token, whitespace stripped.
      godotVersion = lib.trim (builtins.readFile ./.godot-version);
      # The official downloads of each Godot version, with Godot's published
      # SHA-512 sums: the editor zip here, the export templates for the
      # release workflow (rust/psiv-release). A version bump in
      # .godot-version fails here until its downloads are added, so the shell
      # never runs a Godot nobody checked (rust/psiv-check/src/godot_pins.rs
      # keeps the two in step).
      godotDownloads = (builtins.fromJSON (builtins.readFile ./tools/godot-downloads.json)).${godotVersion}
        or (throw "flake.nix: add Godot ${godotVersion}'s downloads to tools/godot-downloads.json");

      godotFor = pkgs:
        let
          # Xvfb's GLX loads the software rasterizer from LIBGL_DRIVERS_PATH; its
          # built-in path is NixOS's /run/opengl-driver, which a host without
          # graphics configured lacks, and without GLX Godot falls back to EGL.
          # libglvnd's EGL in turn needs __EGL_VENDOR_LIBRARY_DIRS pointing at
          # Mesa's egl_vendor.d (50_mesa.json), or Godot 4.7.2 segfaults at
          # drivers/egl/egl_manager.cpp:470 (#770). Each wrapper sets these paths
          # for its own process only, so other GL programs started from the shell
          # keep the host's drivers; godot-runtime-env.json shares the exact same
          # closure with exported Linux binaries (rust/psiv-release/src/linux_runtime.rs).
          driPath = "${pkgs.mesa}/lib/dri";
          eglVendorDir = "${pkgs.mesa}/share/glvnd/egl_vendor.d";

          # What the official binary loads at run time: X11 and software OpenGL
          # for the captures under Xvfb (tools/certify.py), fonts, audio and input.
          godotLibraries = with pkgs; [
            libx11 libxcursor libxinerama libxext libxrandr libxrender libxi
            libxkbcommon fontconfig libglvnd mesa vulkan-loader wayland
            alsa-lib libpulseaudio dbus udev speechd-minimal
          ];
          godotLibraryPath = lib.makeLibraryPath godotLibraries;
          runtimeEnvJson = pkgs.writeText "godot-runtime-env.json" (builtins.toJSON {
            LD_LIBRARY_PATH = godotLibraryPath;
            LIBGL_DRIVERS_PATH = driPath;
            __GLX_VENDOR_LIBRARY_NAME = "mesa";
            __EGL_VENDOR_LIBRARY_DIRS = eglVendorDir;
            NIX_LD = "${pkgs.glibc}/lib/ld-linux-x86-64.so.2";
          });
        in
        {
          godot = pkgs.stdenv.mkDerivation {
            pname = "godot-official";
            version = godotVersion;
            src = pkgs.fetchurl {
              url = "https://github.com/godotengine/godot/releases/download/${godotVersion}-stable/${godotDownloads.editor.file}";
              sha512 = godotDownloads.editor.sha512;
            };
            nativeBuildInputs = [ pkgs.unzip pkgs.autoPatchelfHook pkgs.makeWrapper ];
            dontConfigure = true;
            dontBuild = true;
            dontStrip = true;
            unpackPhase = "unzip -q $src";
            installPhase = ''
              install -Dm755 Godot_v${godotVersion}-stable_linux.x86_64 $out/libexec/godot
              makeWrapper $out/libexec/godot $out/bin/godot \
                --prefix LD_LIBRARY_PATH : ${godotLibraryPath} \
                --set __GLX_VENDOR_LIBRARY_NAME mesa \
                --set LIBGL_DRIVERS_PATH ${driPath} \
                --set __EGL_VENDOR_LIBRARY_DIRS ${eglVendorDir}
              install -Dm644 ${runtimeEnvJson} $out/share/godot-runtime-env.json
            '';
          };

          xvfb = pkgs.runCommand "xvfb-swrast" { nativeBuildInputs = [ pkgs.makeWrapper ]; } ''
            makeWrapper ${pkgs.xvfb}/bin/Xvfb $out/bin/Xvfb --set LIBGL_DRIVERS_PATH ${driPath}
            makeWrapper ${pkgs.xvfb-run}/bin/xvfb-run $out/bin/xvfb-run --set LIBGL_DRIVERS_PATH ${driPath}
          '';
        };

      # The checks' Python, with what tools/ and tests/ import.
      pythonFor = pkgs: pkgs.python3.withPackages (ps: [ ps.pillow ps.numpy ]);

      # The Rust toolchain rust-toolchain.toml pins, plus `extra` components.
      toolchainFor = pkgs: extra:
        let spec = (builtins.fromTOML (builtins.readFile ./rust-toolchain.toml)).toolchain; in
        pkgs.rust-bin.fromRustupToolchain (spec // { components = (spec.components or [ ]) ++ extra; });

      # The Rust tests that load the ROM-derived runtime-pack, which CI never
      # has: they panic without it instead of skipping (#15). The rest of the
      # workspace runs. Names are exact, so a renamed test runs again and fails
      # until it is listed, and a new test that needs the pack fails CI until
      # it skips on its own or is listed here. psiv-check fails an entry that
      # no Rust source defines.
      packTests = [
        # rust/psiv-godot/src/audio.rs
        "audio::tests::debug_track_bank_contains_the_pack_path"
        "audio::tests::every_extracted_record_can_start_three_driver_ticks"
        "audio::tests::real_piata_track_first_ticks_are_deterministic_and_include_dac"
        "audio::tests::the_live_machine_keeps_no_trace_and_tracing_changes_no_pcm"
        # rust/psiv-frame/src/battle/art.rs
        "battle::art::tests::igglanova_boss_uses_pack_positions_palette_and_event_background"
        "battle::art::tests::retail_battle_art_pack_has_the_declared_shape"
        # rust/psiv-runtime/src/effects.rs
        "effects::tests::rescued_zema_and_petrified_birth_valley_select_their_actual_palette_sheets"
        # rust/psiv-runtime/src/scene_crash_tests.rs
        "scene_map_tests::crash::crash_landing_writes_five_live_bg_frames_before_flag_and_reload"
        # rust/psiv-runtime/src/scene_map_tests.rs
        "scene_map_tests::alarm_blocks_for_eight_stages_in_each_direction_before_dialogue"
        "scene_map_tests::birth_valley_door_animates_collision_then_warps_and_survives_reload"
        "scene_map_tests::elevators_open_ride_step_out_close_and_return_using_the_real_tables"
        # rust/psiv-runtime/src/scene_strip_club_tests.rs
        "scene_map_tests::strip_club::a_pan_with_nothing_to_do_takes_no_frame"
        "scene_map_tests::strip_club::an_empty_x_leg_goes_straight_to_y_and_the_pan_still_ends"
        "scene_map_tests::strip_club::both_pans_hold_the_scene_from_every_column_of_the_trigger_row"
        # rust/psiv-runtime/src/scene_vahal_tests.rs
        "scene_map_tests::vahal::belts_carry_the_party_to_the_first_cell_off_the_belt_and_the_terminal_flag_swaps_the_event"
        "scene_map_tests::vahal::the_dominators_aftermath_runs_from_its_trigger_with_the_real_party"
        "scene_map_tests::vahal::the_first_vahal_platform_rides_down_and_back_through_the_ordinary_trigger"
        "scene_map_tests::vahal::the_four_weapon_plant_platforms_carry_the_party_fourteen_rows_down"
        "scene_map_tests::vahal::the_second_vahal_platform_rises_from_the_bottom_when_its_flag_is_clear"
        "scene_map_tests::vahal::the_story_triggers_fire_once_on_their_flags_and_say_their_lines"
        "scene_map_tests::vahal::the_terminals_flip_the_belt_flag_of_the_half_the_leader_stands_in"
        "scene_map_tests::vahal::walking_the_belt_off_its_entry_box_starts_nothing"
        "scene_map_tests::vahal::wren_installs_the_burst_roc_and_the_positron_bolt_from_their_chests"
        # rust/psiv-runtime/src/session/battle/player_tests.rs
        "session::battle::player_tests::session_round_applies_arows_global_event_to_off_party_records"
        "session::battle::player_tests::tp_event_updates_only_its_recipient_at_the_played_beat"
        # rust/psiv-runtime/src/suites/camp_equipment.rs
        "suites::camp_equipment::alys_can_equip_two_slashers_and_keep_them_after_reload"
        # rust/psiv-runtime/src/suites/camp_order.rs
        "suites::camp_order::camp_order_is_atomic_preserves_positions_and_stats_and_survives_save"
        # rust/psiv-runtime/src/suites/player_abilities.rs
        "suites::player_abilities::player_ability_dispatch_inventory"
        # rust/psiv-runtime/tests/session_map_updates.rs
        "camera_damping_runs_between_driver_latch_and_camera_commit"
        "canceller_chest_input_defers_the_story_write_until_its_window_closes"
        "menu_and_dialogue_frames_park_updates_but_not_the_absolute_clock"
        "positional_encounter_override_preserves_the_unsigned_inclusive_boundary"
        "rykros_countdown_and_single_rng2_reload_share_the_field_seed"
        "tower_chest_conjunctions_set_story_flags_only_when_all_bits_hold"
        "tunnels_and_sine_scroll_emit_exact_sparse_presentation_writes"
        "unused_chest_clear_and_music_writes_reach_persistent_state"
        "zelan_canceller_requires_the_chest_bit_not_inventory_or_temporary_flags"
        # rust/psiv-runtime/tests/session_map_updates_palette.rs
        "edge_clear_rotate_and_blob_copies_follow_the_map_list_order"
        "edge_sliding_blob_and_signed_scroll_keep_separate_counters"
        "no_update_entry_has_no_palette_or_state_side_effects"
        "palette_counters_are_independent_and_wrap_at_their_own_table_bounds"
        "shutdown_gates_stop_counters_and_reunion_bypasses_both"
        "strip_lights_use_the_local_duration_byte_and_park_it_in_a_menu"
      ];

      # Compile the repository checks, native verdicts, gate and oracle host
      # manager once. Only the test sandboxes export executable overrides. The
      # development shell must keep building from the worktree under test.
      # The helpers' Rust tests run in rust-test with the rest of the workspace.
      helpersFor = pkgs:
        let craneLib = (burrow.inputs.crane.mkLib pkgs).overrideToolchain (toolchainFor pkgs [ ]); in
        craneLib.buildPackage {
          src = lib.cleanSource self;
          pname = "psiv-helpers";
          version = "0.1.0";
          cargoToml = ./rust/Cargo.toml;
          cargoLock = ./rust/Cargo.lock;
          postUnpack = "cd $sourceRoot/rust && sourceRoot=.";
          cargoExtraArgs = "--locked -p psiv-native-verify -p psiv-check -p psiv-gate -p psiv-oracle";
          doCheck = false;
          strictDeps = true;
        };

      # A caller preparing a worktree needs the gate from the trusted
      # revision. Give it the same executable the sandbox tests exercise,
      # without carrying psiv-check and psiv-native-verify in its closure.
      gateFor = pkgs:
        let helpers = helpersFor pkgs; in
        pkgs.runCommand "psiv-gate" {
          meta.mainProgram = "psiv-gate";
          disallowedReferences = [ helpers ];
        } ''
          install -Dm755 ${helpers}/bin/psiv-gate "$out/bin/psiv-gate"
          "$out/bin/psiv-gate" --help >/dev/null
        '';

      # The Rust checks over the whole tree: fmt, clippy on all targets with
      # warnings as errors, the workspace tests, and cargo-deny's licence and
      # source allowlist (rust/deny.toml) over the dependency graph, read
      # offline from the vendored crates. Both opn2 and reborn-kit are vendored
      # at the commits Cargo.lock pins. The tests run in the test profile,
      # as `cargo test` builds them (rust/Cargo.toml states its overflow
      # checks and debug assertions), from the whole tree because some read
      # files outside rust/. psiv-check's tests make throwaway Git
      # repositories, so git is there.
      rustChecks = pkgs:
        let
          craneLib = (burrow.inputs.crane.mkLib pkgs).overrideToolchain (toolchainFor pkgs [ ]);
          common = {
            src = lib.cleanSource self;
            pname = "psiv";
            version = "0.1.0";
            strictDeps = true;
            cargoToml = ./rust/Cargo.toml;
            cargoLock = ./rust/Cargo.lock;
            postUnpack = "cd $sourceRoot/rust && sourceRoot=.";
            cargoExtraArgs = "--locked --workspace";
            CARGO_PROFILE = "";
          };
          cargoArtifacts = craneLib.buildDepsOnly common;
        in
        {
          rust-fmt = craneLib.cargoFmt (common // { cargoExtraArgs = "--all"; passthru.testFiles = [ ]; });
          rust-clippy = craneLib.cargoClippy (common // {
            inherit cargoArtifacts;
            cargoClippyExtraArgs = "--all-targets -- -D warnings";
            passthru.testFiles = [ ];
          });
          rust-test = craneLib.cargoTest (common // {
            inherit cargoArtifacts;
            # Use the same software display wrapper as the shipped client.
            # The certification launch tests exercise real concurrent X servers.
            nativeBuildInputs = [ pkgs.git (godotFor pkgs).xvfb ];
            passthru.testFiles = [ "rust/**" ];
            cargoTestExtraArgs = "--no-fail-fast -- --exact "
              + lib.concatMapStringsSep " " (name: "--skip ${name}") packTests;
          });
          # crane puts cargoExtraArgs before `deny`, where cargo takes only
          # its global flags.
          rust-deny = craneLib.cargoDeny (common // {
            cargoExtraArgs = "--locked";
            cargoDenyChecks = "licenses sources";
            passthru.testFiles = [ ];
          });
        };

      # The documentation and size checks need no local inputs; the first
      # skips the ps4.asm citations without the disassembly and the
      # cartridge-table comparison without a pack
      # (docs/DEVELOPMENT.md#run-checks). Both list the change's files with
      # git (rust/psiv-check/src/repo_files.rs), so they run in a fresh
      # repository holding the tree.
      docsCheck = pkgs:
        let
          gate = gateFor pkgs;
          helpers = helpersFor pkgs;
          # Use the same file patterns in the negative lane and in unittest.
          # The replay launchers are mandatory. Native policy suites migrate to
          # rust-test independently, so each optional family may become empty.
          platformTests = [
            "tests/test_verify_native_tape.py"
            "tests/test_verify_native_route.py"
            "tests/test_verify_native_flash_attack.py"
            "tests/test_tape_observations.py"
            "tests/test_native_*.py"
            "tests/test_memory_policy_*.py"
          ];
        in {

        docs = pkgs.runCommand "psiv-docs" { passthru.testFiles = [ ]; nativeBuildInputs = [ pkgs.git ]; } ''
          cp -r --no-preserve=mode ${self} tree
          cd tree
          git init -q
          ${helpers}/bin/psiv-check docs
          touch $out
        '';
        # The gate's own tests (every tests/test_gate*.py), which need no
        # local inputs: fake commands in throwaway repositories. They run
        # here so a change to the gate is tested in CI, and its new tests can
        # show they fail on its base (burrow's negative), which a check that
        # only reads them can't. Found by name, so a new gate test file joins
        # without this list changing (the negative runs the base's flake).
        gate-tests = pkgs.runCommand "psiv-gate-tests" {
          passthru.gatePackage = gate;
          passthru.testFiles = [
            "tests/test_gate*.py"
            "tests/test_heavy_lock.py"
            "tests/test_heavy_lock_runner_wait.py"
          ];
          nativeBuildInputs = [ (pythonFor pkgs) pkgs.git ];
          PSIV_GATE_BINARY = lib.getExe gate;
          PSIV_ORACLE_BINARY = "${helpers}/bin/psiv-oracle";
        } ''
          cp -r --no-preserve=mode ${self} tree
          cd tree
          export HOME=$TMPDIR
          python3 -m unittest $(printf '%s\n' tests/test_gate*.py | sed 's/\.py$//; s#/#.#g')
          touch $out
        '';
        # ROM-free native platform verdicts. These use synthetic samples, never
        # local game assets.
        platform-tests = pkgs.runCommand "psiv-platform-tests" {
          passthru.testFiles = platformTests;
          nativeBuildInputs = [ (pythonFor pkgs) pkgs.git ];
          PSIV_GATE_BINARY = lib.getExe gate;
          PSIV_NATIVE_VERIFY_BINARY = "${helpers}/bin/psiv-native-verify";
          PSIV_ORACLE_BINARY = "${helpers}/bin/psiv-oracle";
        } ''
          cp -r --no-preserve=mode ${self} tree
          cd tree
          git init -q
          export HOME=$TMPDIR
          shopt -s nullglob
          python3 -m unittest ${lib.concatStringsSep " " platformTests}
          touch $out
        '';
        # Oracle fixture extraction and reload timing tests (every
        # tests/test_oracle_battle_fixture*.py), which read fake logs and
        # the tracked fixtures and need no local inputs. They run here so a
        # change to the extractor can show its new tests fail on its base
        # (burrow's negative), which a check that only reads them can't.
        # Found by name, like gate-tests. runCommandCC supplies the compiler
        # for the actual observer and host transport probes.
        oracle-fixture-tests = pkgs.runCommandCC "psiv-oracle-fixture-tests" {
          passthru.testFiles = [ "tests/test_oracle_battle_fixture*.py" ];
          nativeBuildInputs = [ (pythonFor pkgs) pkgs.git ];
          PSIV_ORACLE_BINARY = "${helpers}/bin/psiv-oracle";
        } ''
          cp -r --no-preserve=mode ${self} tree
          cd tree
          export HOME=$TMPDIR
          python3 -m unittest $(printf '%s\n' tests/test_oracle_battle_fixture*.py | sed 's/\.py$//; s#/#.#g')
          touch $out
        '';
        # Oracle host helper and transport tests (every
        # tests/test_oracle_host*.py), which exercise the host builder and
        # manager without private inputs. Found by name, like gate-tests, so
        # a new host transport suite joins automatically without dropping the
        # existing host tests and can fail on its base in burrow's negative.
        # runCommandCC supplies gcc for the C host compile cases, and git init
        # backs repo_files wiring scans.
        oracle-host-tests = pkgs.runCommandCC "psiv-oracle-host-tests" {
          passthru.testFiles = [ "tests/test_oracle_host*.py" ];
          nativeBuildInputs = [ (pythonFor pkgs) pkgs.git ];
          PSIV_ORACLE_BINARY = "${helpers}/bin/psiv-oracle";
        } ''
          cp -r --no-preserve=mode ${self} tree
          cd tree
          git init -q
          export HOME=$TMPDIR
          shopt -s nullglob
          files=(tests/test_oracle_host*.py)
          if [ ''${#files[@]} -eq 0 ]; then
            echo "oracle-host-tests: no tests/test_oracle_host*.py files found" >&2
            exit 1
          fi
          modules=()
          for f in "''${files[@]}"; do
            f=''${f%.py}
            modules+=("''${f//\//.}")
          done
          python3 -m unittest "''${modules[@]}"
          touch $out
        '';
        # The certify pair table's tests (every tests/test_certify*.py),
        # which read the tracked recipes and tapes and need no local inputs.
        # They run here so a PR that adds or changes a certified pair can
        # show its test edit fails on its base (burrow's negative), which a
        # suite no check runs can't. Found by name, like gate-tests.
        certify-tests = pkgs.runCommand "psiv-certify-tests" {
          passthru.testFiles = [ "tests/test_certify*.py" ];
          nativeBuildInputs = [ (pythonFor pkgs) pkgs.git ];
          PSIV_GATE_BINARY = lib.getExe gate;
          PSIV_NATIVE_VERIFY_BINARY = "${helpers}/bin/psiv-native-verify";
          PSIV_ORACLE_BINARY = "${helpers}/bin/psiv-oracle";
        } ''
          cp -r --no-preserve=mode ${self} tree
          cd tree
          git init -q
          export HOME=$TMPDIR
          python3 -m unittest $(printf '%s\n' tests/test_certify*.py | sed 's/\.py$//; s#/#.#g')
          touch $out
        '';
        # The 1,000-line rule (rust/psiv-check/src/size.rs).
        size = pkgs.runCommand "psiv-size" { passthru.testFiles = [ ]; nativeBuildInputs = [ pkgs.git ]; } ''
          cp -r --no-preserve=mode ${self} tree
          cd tree
          git init -q
          ${helpers}/bin/psiv-check size
          touch $out
        '';
        # The source-level float guard (rust/psiv-check/src/float_guard/mod.rs).
        float = pkgs.runCommand "psiv-float" { passthru.testFiles = [ ]; nativeBuildInputs = [ pkgs.git ]; } ''
          cp -r --no-preserve=mode ${self} tree
          cd tree
          git init -q
          ${helpers}/bin/psiv-check float
          touch $out
        '';
      };

      # Run in the check's shell or a subshell that lasts for the check.
      # -displayfd writes a line once the listener is ready. A failed exec
      # closes the pipe immediately, and a stalled startup has a deadline.
      startXvfb = args: ''
        xvfbLog=$(mktemp)
        exec {displayFd}< <(
          exec Xvfb -displayfd 3 ${lib.escapeShellArgs args} 3>&1 >"$xvfbLog" 2>&1
        )
        server=$!
        trap 'kill "$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true' EXIT
        if ! read -r -t 30 -u "$displayFd" number || ! [[ "$number" =~ ^[0-9]+$ ]]; then
          cat "$xvfbLog" >&2
          echo "Xvfb failed to report a display within 30 seconds" >&2
          exit 1
        fi
        exec {displayFd}<&-
        export DISPLAY=":$number"
      '';

      # The shell's Godot gets a software GLX context under the shell's Xvfb,
      # started as tools/certify.py starts them (reading xvfb_args and
      # godot_flags from tools/certify_flags.json), on a throwaway one-scene
      # project. Every capture under Xvfb needs that context, and only a run
      # shows it: a nixpkgs bump that breaks it (#538) fails here, at the
      # bump's PR, instead of at the next certify run. Godot's wrapper puts its
      # own Mesa first on LD_LIBRARY_PATH, so it never loads a Mesa built
      # against a newer glibc than its own (the #538 crash: no fbconfig, then
      # EGL, then SIGSEGV).
      glCheck = pkgs:
        let
          g = godotFor pkgs;
          certifyFlags = builtins.fromJSON (builtins.readFile ./tools/certify_flags.json);
          godotFlags = lib.escapeShellArgs certifyFlags.godot_flags;
        in
        {
          godot-gl = pkgs.runCommand "psiv-godot-gl" {
            passthru.testFiles = [ ];
            nativeBuildInputs = [ g.godot g.xvfb ];
          } ''
            set -euo pipefail
            export HOME=$TMPDIR XDG_DATA_HOME=$TMPDIR/data XDG_CONFIG_HOME=$TMPDIR/config \
              XDG_CACHE_HOME=$TMPDIR/cache
            cd $TMPDIR
            mkdir project
            printf '%s\n' 'config_version=5' '[application]' 'config/name="gl-check"' \
              'run/main_scene="res://main.tscn"' >project/project.godot
            printf '%s\n' '[gd_scene format=3]' "" '[node name="Main" type="Node2D"]' >project/main.tscn

            ${startXvfb certifyFlags.xvfb_args}
            status=0
            LIBGL_ALWAYS_SOFTWARE=1 timeout 120 \
              godot --path project ${godotFlags} --quit-after 10 >godot.log 2>&1 || status=$?
            egl_status=0
            LIBGL_ALWAYS_SOFTWARE=1 timeout 120 \
              godot --path project --display-driver x11 --rendering-driver opengl3_es \
              --audio-driver Dummy --quit-after 10 >godot-egl.log 2>&1 || egl_status=$?
            cat godot.log
            if [ "$status" != 0 ]; then echo "Godot exited $status under Xvfb"; exit 1; fi
            if grep -q '"fbc" is null' godot.log; then echo "GLX offered Godot no fbconfig"; exit 1; fi
            if ! grep -q '^OpenGL API .*llvmpipe' godot.log; then
              echo "Godot got no llvmpipe OpenGL context under Xvfb"; exit 1
            fi
            cat godot-egl.log
            if [ "$egl_status" != 0 ]; then echo "Godot EGL exited $egl_status under Xvfb"; exit 1; fi
            if grep -q 'EGL_EXT_platform_base not found' godot-egl.log; then
              echo "EGL loaded no Mesa vendor driver under Xvfb"; exit 1
            fi
            if ! grep -q '^OpenGL API OpenGL ES .*llvmpipe' godot-egl.log; then
              echo "Godot got no llvmpipe OpenGL ES (EGL) context under Xvfb"; exit 1
            fi
            touch $out
          '';
        };

      # Opt-in checks for the standalone Bevy workspace once bevy/Cargo.toml
      # lands, keeping its desktop/Vulkan graph out of the portable workspace.
      bevyChecks = pkgs:
        lib.optionalAttrs (builtins.pathExists (self + "/bevy/Cargo.toml")) (
          import ./nix/bevy.nix {
            inherit self burrow pkgs startXvfb;
            toolchain = toolchainFor pkgs [ ];
            xvfb = (godotFor pkgs).xvfb;
          }
        );

      project = burrow.lib.project {
        inherit self;
        # The official Godot build is x86-64 Linux.
        systems = [ "x86_64-linux" ];
        python = { };
        packages = pkgs:
          let g = godotFor pkgs; in
          [
            (toolchainFor pkgs [ "rust-src" "rust-analyzer" ])
            g.godot
            g.xvfb
            pkgs.cargo-deny
            pkgs.shellcheck
            pkgs.strace
            pkgs.git
            pkgs.pkg-config
          ];
        checks = pkgs: rustChecks pkgs // bevyChecks pkgs // docsCheck pkgs // glCheck pkgs;
      };
    in
    project // {
      # Reuse the tested package, including the project's toolchain overlay.
      packages = lib.mapAttrs (_: checks: {
        psiv-gate = checks.gate-tests.gatePackage;
      }) project.checks;

      devShells = lib.mapAttrs (system: shells: shells // {
        default = shells.default.overrideAttrs (old:
          let
            pkgs = burrow.inputs.nixpkgs.legacyPackages.${system};
            g = godotFor pkgs;
          in
          {
            # The checks' Python goes first on PATH, ahead of the plain one
            # burrow's shell brings with ruff and uv.
            nativeBuildInputs = [ (pythonFor pkgs) ] ++ old.nativeBuildInputs;
            shellHook = (old.shellHook or "") + ''
              export PSIV_GODOT=${g.godot}/bin/godot
              export PSIV_LINUX_RUNTIME_ENV=${g.godot}/share/godot-runtime-env.json
            '';
          });
      }) project.devShells;
    };
}
