//! Bevy desktop release packaging, notices, checks and first-run smoke tests.

pub mod assemble;
pub mod build;
pub mod notices;
pub mod smoke;

pub use assemble::{assemble, assemble_with, check};
pub use build::{build, build_with};
pub use notices::{BevyNoticesOptions, notices_cmd, write_bevy_notices};
pub use smoke::{BevySmokeOptions, smoke, smoke_with};

use std::collections::BTreeSet;

use crate::{APP, APP_BUILDER_DIRECTORY, APP_EXECUTABLE, PAPERS, PlatformId, ReleaseError};

/// Package name of the Bevy host in `bevy/Cargo.toml`.
pub const BEVY_PACKAGE: &str = "psiv-bevy-preview";
/// Binary name of the Bevy host.
pub const BEVY_BINARY: &str = "psiv-bevy";
/// Workspace package and binary name of the pack builder.
pub const BUILDER_PACKAGE: &str = "psiv-pack";
/// Binary name of the pack builder inside every archive.
pub const BUILDER_BINARY: &str = "psiv-pack";

pub const APP_INFO_PLIST: &str = "PSIV.app/Contents/Info.plist";
pub const APP_PKG_INFO: &str = "PSIV.app/Contents/PkgInfo";
pub const APP_SIGNATURE: &str = "PSIV.app/Contents/_CodeSignature/CodeResources";

/// Smoke-test markers emitted by `psiv-bevy --self-check` and the windowed
/// launcher.
pub const SELF_CHECK_PASS: &str = "PSIV self-check: PASS";
pub const SELF_CHECK_CHECKS: [&str; 5] = [
    "[PASS] pack",
    "[PASS] simulation",
    "[PASS] settings",
    "[PASS] save_dir",
    "[PASS] audio",
];
pub const SANDBOX_FALLBACK: &str = "sandbox-fallback";
pub const PACK_SETUP_MODE: &str = "mode=pack_setup";
pub const MAX_FRAMES_REASON: &str = "reason=max-frames";

/// Static configuration for one Bevy release target platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BevyPlatform {
    pub id: PlatformId,
    pub name: &'static str,
    pub targets: &'static [&'static str],
    pub arch: &'static str,
    pub suffix: &'static str,
    /// Path of the Bevy host executable inside the unpacked archive folder.
    pub executable: &'static str,
    /// Path of the pack builder inside the unpacked archive folder.
    pub builder: &'static str,
    /// File name Cargo writes for the Bevy host in `<target>/release`.
    pub cargo_bevy: &'static str,
    /// File name Cargo writes for the pack builder in `<target>/release`.
    pub cargo_builder: &'static str,
    pub rustflags: &'static [&'static str],
}

pub const BEVY_LINUX: BevyPlatform = BevyPlatform {
    id: PlatformId::Linux,
    name: "linux",
    targets: &["x86_64-unknown-linux-gnu"],
    arch: "x86_64",
    suffix: ".tar.gz",
    executable: "psiv",
    builder: BUILDER_BINARY,
    cargo_bevy: BEVY_BINARY,
    cargo_builder: BUILDER_BINARY,
    rustflags: &["-C", "link-arg=-Wl,--build-id=sha1"],
};

pub const BEVY_WINDOWS: BevyPlatform = BevyPlatform {
    id: PlatformId::Windows,
    name: "windows",
    targets: &["x86_64-pc-windows-msvc"],
    arch: "x86_64",
    suffix: ".zip",
    executable: "PSIV.exe",
    builder: "psiv-pack.exe",
    cargo_bevy: "psiv-bevy.exe",
    cargo_builder: "psiv-pack.exe",
    rustflags: &["-C", "target-feature=+crt-static"],
};

pub const BEVY_MACOS: BevyPlatform = BevyPlatform {
    id: PlatformId::MacOs,
    name: "macos",
    targets: &["aarch64-apple-darwin", "x86_64-apple-darwin"],
    arch: "universal",
    suffix: ".zip",
    executable: APP_EXECUTABLE,
    builder: "PSIV.app/Contents/MacOS/psiv-pack",
    cargo_bevy: BEVY_BINARY,
    cargo_builder: BUILDER_BINARY,
    rustflags: &[],
};

pub const BEVY_PLATFORMS: [BevyPlatform; 3] = [BEVY_LINUX, BEVY_WINDOWS, BEVY_MACOS];

/// Look up a Bevy release platform by CLI name (`linux`, `windows`, `macos`).
pub fn platform_by_name(name: &str) -> Result<&'static BevyPlatform, ReleaseError> {
    BEVY_PLATFORMS
        .iter()
        .find(|p| p.name == name)
        .ok_or_else(|| ReleaseError(format!("unknown platform: {name}")))
}

impl BevyPlatform {
    /// Shipped executable and builder file names in `build` output.
    #[must_use]
    pub(crate) fn artifact_names(&self) -> (&'static str, &'static str) {
        match self.id {
            PlatformId::Linux => ("psiv", "psiv-pack"),
            PlatformId::Windows => ("PSIV.exe", "psiv-pack.exe"),
            PlatformId::MacOs => ("PSIV", "psiv-pack"),
        }
    }

    /// Archive folder stem: `PSIV-<version>-<platform>-<arch>`.
    #[must_use]
    pub fn archive_name(&self, version: &str) -> String {
        format!("PSIV-{version}-{}-{}", self.name, self.arch)
    }

    /// Required file paths below the archive's root folder.
    #[must_use]
    pub fn files(&self) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        for (name, _) in PAPERS {
            set.insert(name.to_owned());
        }
        for name in crate::notices::FILES {
            set.insert(name.to_owned());
        }
        match self.id {
            PlatformId::MacOs => {
                set.insert(APP_INFO_PLIST.to_owned());
                set.insert(APP_PKG_INFO.to_owned());
                set.insert(APP_EXECUTABLE.to_owned());
                set.insert(self.builder.to_owned());
            }
            PlatformId::Linux | PlatformId::Windows => {
                set.insert(self.executable.to_owned());
                set.insert(self.builder.to_owned());
            }
        }
        set
    }

    /// Files only macOS bundle signing adds; accepted when present.
    #[must_use]
    pub fn optional_files(&self) -> BTreeSet<String> {
        if self.id == PlatformId::MacOs {
            BTreeSet::from([APP_SIGNATURE.to_owned()])
        } else {
            BTreeSet::new()
        }
    }

    /// Relative file paths inside the archive that must have executable permissions.
    #[must_use]
    pub fn programs(&self) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        match self.id {
            PlatformId::Windows => {}
            PlatformId::MacOs => {
                set.insert(self.executable.to_owned());
                set.insert(self.builder.to_owned());
            }
            PlatformId::Linux => {
                set.insert(self.executable.to_owned());
                set.insert(self.builder.to_owned());
            }
        }
        set
    }

    /// Path of the application bundle directory inside the archive root.
    #[must_use]
    pub fn app_bundle(&self) -> Option<String> {
        (self.id == PlatformId::MacOs).then(|| APP.to_owned())
    }

    /// Directory inside the archive that holds `self.builder`.
    #[must_use]
    pub fn builder_directory(&self) -> &'static str {
        match self.id {
            PlatformId::MacOs => APP_BUILDER_DIRECTORY,
            PlatformId::Linux | PlatformId::Windows => "",
        }
    }
}
