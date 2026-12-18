# Keep the standalone Bevy host dependency graph separate from the portable
# Rust workspace. Activated by flake.nix only once bevy/Cargo.toml exists.
{
  self,
  burrow,
  pkgs,
  toolchain,
  startXvfb,
  xvfb,
}:
let
  lib = pkgs.lib;
  craneLib = (burrow.inputs.crane.mkLib pkgs).overrideToolchain toolchain;

  bevyDir = self + "/bevy";
  bevyToml = builtins.path {
    path = bevyDir + "/Cargo.toml";
    name = "Cargo.toml";
  };
  bevyLock = builtins.path {
    path = bevyDir + "/Cargo.lock";
    name = "Cargo.lock";
  };

  # Include only what the standalone Bevy workspace reads: its own tree, the
  # portable Rust crates it points at via ../rust/psiv-*, and the MIT zero-ROM
  # sandbox pack at ../packs/sandbox. psiv-pack embeds the tracked battle
  # animation inventory when it builds its library.
  src = lib.cleanSourceWith {
    src = lib.cleanSource self;
    name = "psiv-bevy-source";
    filter =
      path: type:
      let
        rel = lib.removePrefix "${toString self}/" (toString path);
      in
      lib.any
        (
          p:
          rel == p
          || lib.hasPrefix "${p}/" rel
          || (type == "directory" && lib.hasPrefix "${rel}/" p)
        )
        [
          "bevy"
          "rust"
          "packs/sandbox"
          "oracle/fixtures/battle_animation_remainder.json"
        ];
  };

  runtimeLibraries = with pkgs; [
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

  bevyBuildInputs =
    runtimeLibraries
    ++ (with pkgs; [
      alsa-lib
      udev
    ]);

  baseCommon = {
    inherit src;
    pname = "psiv-bevy";
    version = "0.1.0";
    strictDeps = true;
    cargoToml = bevyToml;
    cargoLock = bevyLock;
    postUnpack = "cd $sourceRoot/bevy && sourceRoot=.";
    cargoExtraArgs = "--locked --workspace";
    CARGO_PROFILE = "";
  };

  buildCommon = baseCommon // {
    nativeBuildInputs = [ pkgs.pkg-config ];
    buildInputs = bevyBuildInputs;
  };

  cargoArtifacts = craneLib.buildDepsOnly buildCommon;

  # Run the opt-in software Vulkan (lavapipe) GPU tests in the same sandbox
  # after the ordinary suite so they reuse the binaries Cargo built: headless
  # tests with no display server, then windowed_cli under an isolated Xvfb.
  softwareVulkanHook = pkgs.makeSetupHook { name = "psiv-bevy-software-vulkan"; } (
    pkgs.writeText "psiv-bevy-software-vulkan.sh" ''
      psivBevySoftwareVulkanTests() (
        set -euo pipefail
        unset DISPLAY WAYLAND_DISPLAY WGPU_ADAPTER_NAME WGPU_ADAPTER_NAME_SECONDARY
        XDG_RUNTIME_DIR=$(mktemp -d)
        export XDG_RUNTIME_DIR
        export XDG_CACHE_HOME="$XDG_RUNTIME_DIR/cache"
        export VK_DRIVER_FILES="${pkgs.mesa}/share/vulkan/icd.d/lvp_icd.${pkgs.stdenv.hostPlatform.parsed.cpu.name}.json"
        export LD_LIBRARY_PATH="${lib.makeLibraryPath runtimeLibraries}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
        test -r "$VK_DRIVER_FILES"
        cargoWithProfile test --locked --offline --workspace --lib -- --ignored --test-threads=1
        cargoWithProfile test --locked --offline --workspace --test gpu_suite --test capture_cli -- --ignored --test-threads=1
        ${startXvfb [ "-screen" "0" "1280x960x24" "-nolisten" "tcp" ]}
        cargoWithProfile test --locked --offline --workspace --test windowed_cli --test launcher_cli -- --ignored --test-threads=1
      )
      postCheckHooks+=(psivBevySoftwareVulkanTests)
    ''
  );
in
{
  bevy-fmt = craneLib.cargoFmt (
    baseCommon
    // {
      cargoExtraArgs = "--all";
      passthru.testFiles = [ ];
    }
  );
  bevy-clippy = craneLib.cargoClippy (
    buildCommon
    // {
      inherit cargoArtifacts;
      cargoClippyExtraArgs = "--all-targets -- -D warnings";
      passthru.testFiles = [ ];
    }
  );
  bevy-test = craneLib.cargoTest (
    buildCommon
    // {
      inherit cargoArtifacts;
      nativeBuildInputs =
        buildCommon.nativeBuildInputs
        ++ lib.optionals pkgs.stdenv.isLinux [
          xvfb
          softwareVulkanHook
        ];
      passthru.testFiles = [ "bevy/**" ];
    }
  );
  # crane puts cargoExtraArgs before `deny`, where cargo takes only its global
  # flags; cargoDenyExtraArgs passes offline/frozen workspace flags to deny.
  bevy-deny = craneLib.cargoDeny (
    baseCommon
    // {
      cargoExtraArgs = "--locked";
      cargoDenyExtraArgs = "--offline --frozen --workspace";
      cargoDenyChecks = "licenses sources";
      passthru.testFiles = [ ];
    }
  );
}
