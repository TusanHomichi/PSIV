{
  # `nix develop` for the development shell (docs/DEVELOPMENT.md#current-environment),
  # or direnv through `.envrc`; `nix flake check` for the part of the gate that
  # needs no local inputs, which is what CI runs (.github/workflows/flake.yml).
  # Versions keep their one owner: rust-toolchain.toml pins Rust.
  description = "PSIV";

  inputs = {
    nixpkgs.url = "git+https://github.com/NixOS/nixpkgs?ref=nixos-26.05&shallow=1";
    # PSIV's Rust pin owns its revision directly so lock maintenance keeps it pinned.
    rust-overlay = {
      url = "git+https://github.com/oxalica/rust-overlay?rev=0e754f122e4ba67a11066ca5e6c469e421a083cc&shallow=1";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    crane.url = "git+https://github.com/ipetkov/crane?shallow=1";
  };

  outputs = { self, nixpkgs, rust-overlay, crane }:
    let
      lib = nixpkgs.lib;
      system = "x86_64-linux";
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ rust-overlay.overlays.default ];
      };

      # Xvfb's GLX loads the software rasterizer from LIBGL_DRIVERS_PATH; its
      # built-in path is NixOS's /run/opengl-driver, which a host without
      # graphics configured lacks.
      xvfbFor = pkgs:
        let
          driPath = "${pkgs.mesa}/lib/dri";
        in
        pkgs.runCommand "xvfb-swrast" { nativeBuildInputs = [ pkgs.makeWrapper ]; } ''
          makeWrapper ${pkgs.xvfb}/bin/Xvfb $out/bin/Xvfb --set LIBGL_DRIVERS_PATH ${driPath}
          makeWrapper ${pkgs.xvfb-run}/bin/xvfb-run $out/bin/xvfb-run --set LIBGL_DRIVERS_PATH ${driPath}
        '';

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
        let craneLib = (crane.mkLib pkgs).overrideToolchain (toolchainFor pkgs [ ]); in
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
      # offline from the vendored crates. reborn-kit is vendored at the commit
      # Cargo.lock pins; opn2 and sn76489 come from crates.io. The tests run in the test profile,
      # as `cargo test` builds them (rust/Cargo.toml states its overflow
      # checks and debug assertions), from the whole tree because some read
      # files outside rust/. psiv-check's tests make throwaway Git
      # repositories, so git is there.
      rustChecks = pkgs:
        let
          craneLib = (crane.mkLib pkgs).overrideToolchain (toolchainFor pkgs [ ]);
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
            # Use the same software display wrapper as the Bevy desktop checks.
            nativeBuildInputs = [ pkgs.git (xvfbFor pkgs) ];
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
          gateTests = [
            "tests/test_gate*.py"
            "tests/test_heavy_lock*.py"
          ];
        in {

        docs = pkgs.runCommand "psiv-docs" { passthru.testFiles = [ ]; nativeBuildInputs = [ pkgs.git ]; } ''
          cp -r --no-preserve=mode ${self} tree
          cd tree
          git init -q
          ${helpers}/bin/psiv-check docs
          touch $out
        '';
        # Run the same files burrow's negative check attributes to this
        # lane. The lock suites can migrate independently to rust-test.
        gate-tests = pkgs.runCommand "psiv-gate-tests" {
          passthru.gatePackage = gate;
          passthru.testFiles = gateTests;
          nativeBuildInputs = [ (pythonFor pkgs) pkgs.git ];
          PSIV_GATE_BINARY = lib.getExe gate;
          PSIV_ORACLE_BINARY = "${helpers}/bin/psiv-oracle";
        } ''
          cp -r --no-preserve=mode ${self} tree
          cd tree
          export HOME=$TMPDIR
          # Never let an empty expansion turn into unittest discovery.
          test -f tests/test_gate.py
          shopt -s nullglob
          python3 -m unittest ${lib.concatStringsSep " " gateTests}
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
        # Exercise the public launcher, compiled input identity and the plan
        # consumed by the oracle tools. The Rust suite checks the pair table,
        # regeneration recipes and scheduling rules without local inputs.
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

      # Opt-in checks for the standalone Bevy workspace once bevy/Cargo.toml
      # lands, keeping its desktop/Vulkan graph out of the portable workspace.
      bevyChecks = pkgs:
        lib.optionalAttrs (builtins.pathExists (self + "/bevy/Cargo.toml")) (
          import ./nix/bevy.nix {
            inherit self crane pkgs startXvfb;
            toolchain = toolchainFor pkgs [ ];
            xvfb = xvfbFor pkgs;
          }
        );

      xvfb = xvfbFor pkgs;
      bevyLibraries = with pkgs; [
        alsa-lib
        udev
        libx11
        libxcursor
        libxext
        libxi
        libxkbcommon
        libxrandr
        libxrender
        vulkan-loader
        wayland
      ];
      bevyLibraryPath = lib.makeLibraryPath bevyLibraries;
      bevyPkgConfigPath = lib.concatStringsSep ":" [
        (lib.makeSearchPathOutput "dev" "lib/pkgconfig" bevyLibraries)
        (lib.makeSearchPathOutput "dev" "share/pkgconfig" bevyLibraries)
      ];
      lavapipeIcd = "${pkgs.mesa}/share/vulkan/icd.d/lvp_icd.${pkgs.stdenv.hostPlatform.parsed.cpu.name}.json";
      checksSet = rustChecks pkgs // bevyChecks pkgs // docsCheck pkgs;
    in
    {
      checks.${system} = checksSet;

      # Reuse the tested package, including the project's toolchain overlay.
      packages.${system} = {
        psiv-gate = checksSet.gate-tests.gatePackage;
      };

      devShells.${system}.default = pkgs.mkShell {
        packages = [
          (pythonFor pkgs)
          pkgs.curl
          (toolchainFor pkgs [ "rust-src" "rust-analyzer" ])
          xvfb
          pkgs.cargo-deny
          pkgs.shellcheck
          pkgs.strace
          pkgs.git
          pkgs.pkg-config
          pkgs.ruff
        ] ++ bevyLibraries;
        shellHook = ''
          export PKG_CONFIG_PATH="${bevyPkgConfigPath}''${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
          export LD_LIBRARY_PATH="${bevyLibraryPath}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
          if [ -z "''${VK_DRIVER_FILES:-}" ] && [ -z "''${VK_ICD_FILENAMES:-}" ]; then
            export VK_DRIVER_FILES="${lavapipeIcd}"
            export VK_ICD_FILENAMES="${lavapipeIcd}"
          fi
        '';
      };
    };
}
