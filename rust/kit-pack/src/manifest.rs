//! `mod.json`: the shared manifest fields, their checks, and the
//! [`mod_manifest!`](crate::mod_manifest) macro a game uses to declare its
//! manifest type with its own extra fields.
//!
//! The macro generates one plain struct with every field (shared and the
//! game's), so `serde` rejects unknown keys and `schemars` describes the whole
//! file exactly as a hand-written struct would. The engine reads the shared
//! fields through the [`Manifest`] trait the macro implements.

use crate::compat::{
    Product, VersionCompatibilityPolicy, VersionKind, check_version_compatibility,
};
use crate::error::ModError;
use crate::layout::MOD_MANIFEST_FILE;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fmt::Debug;
use std::path::Path;

/// What a game fixes about its `mod.json` beyond the shared fields: the
/// version windows it accepts, the names its diagnostics quote, and checks of
/// its own extension fields.
pub trait ManifestFormat {
    /// Window for `mod.json`'s own `format_version`.
    const MOD_FORMAT_COMPATIBILITY: VersionCompatibilityPolicy;
    /// Window for `mod.json`'s target `pack_format_version`.
    const PACK_FORMAT_COMPATIBILITY: VersionCompatibilityPolicy;
    /// Names quoted in version diagnostics.
    const PRODUCT: Product;
    /// Subdirectories of a mod folder the game reads besides `patches/` and
    /// `assets/`; the mod manager reports files two mods both supply there.
    const EXTRA_MOD_DIRS: &'static [&'static str] = &[];

    /// Checks the game's extension fields once the shared fields passed.
    fn validate_extensions(&self) -> Result<(), String> {
        Ok(())
    }

    /// Fills extension fields this manifest leaves unset from `existing`, the
    /// manifest already in a folder `diff_packs` re-exports into.
    fn inherit_extensions(&mut self, _existing: &Self) {}
}

/// The shared fields of a game's manifest type. Implemented by
/// [`mod_manifest!`](crate::mod_manifest); the engine is generic over it.
pub trait Manifest:
    ManifestFormat + Clone + Debug + PartialEq + Eq + Serialize + DeserializeOwned + Send + Sync
{
    /// Every `mod.json` key the type models, in declaration order.
    const KEYS: &'static [&'static str];

    /// Stable slug (`[a-z0-9_-]`).
    fn id(&self) -> &str;
    /// Human-readable display name.
    fn name(&self) -> &str;
    /// Mod version string.
    fn version(&self) -> &str;
    /// `mod.json` format version.
    fn format_version(&self) -> u32;
    /// Target pack format version.
    fn pack_format_version(&self) -> u32;
    /// Sort key relative to other mods.
    fn order(&self) -> i32;
    /// Whether directory discovery loads this mod automatically.
    fn enabled(&self) -> bool;
    /// Sets [`Self::enabled`].
    fn set_enabled(&mut self, enabled: bool);
    /// Prerequisite mod IDs.
    fn dependencies(&self) -> &[String];
    /// Whether this mod replaces the base pack (a total conversion).
    fn replaces_base(&self) -> bool;
    /// Fills shared and extension fields this manifest leaves unset from
    /// `existing` (see [`ManifestFormat::inherit_extensions`]).
    fn inherit_from(&mut self, existing: &Self);
}

/// Defaults the generated manifest's `serde` attributes name.
#[doc(hidden)]
pub mod defaults {
    /// Default `order`.
    #[must_use]
    pub const fn order() -> i32 {
        100
    }

    /// Default `enabled`.
    #[must_use]
    pub const fn enabled() -> bool {
        true
    }

    /// Whether `value` is `false` (skips serializing `replaces_base: false`).
    #[must_use]
    pub const fn is_false(value: &bool) -> bool {
        !*value
    }
}

/// Validates the shared fields of `manifest` and then its extensions, against
/// explicit format-version policies.
pub fn validate_manifest<M: Manifest>(
    manifest: &M,
    manifest_path: &Path,
    mod_policy: VersionCompatibilityPolicy,
    pack_policy: VersionCompatibilityPolicy,
) -> Result<(), ModError> {
    let id = manifest.id();
    let who = if id.is_empty() {
        manifest_path.display().to_string()
    } else {
        id.to_owned()
    };
    if let Err(detail) = check_version_compatibility(
        VersionKind::ModFormat,
        manifest.format_version(),
        mod_policy,
        M::PRODUCT,
    ) {
        return Err(ModError::new(who, MOD_MANIFEST_FILE, detail));
    }
    if !is_valid_mod_id(id) {
        return Err(ModError::new(
            who,
            MOD_MANIFEST_FILE,
            format!(
                "invalid mod id {id:?}: use 1..=64 ASCII lowercase letters, digits, '-' or '_'"
            ),
        ));
    }
    if manifest.name().trim().is_empty() {
        return Err(ModError::new(
            id,
            MOD_MANIFEST_FILE,
            "name must not be empty",
        ));
    }
    if manifest.version().trim().is_empty() {
        return Err(ModError::new(
            id,
            MOD_MANIFEST_FILE,
            "version must not be empty",
        ));
    }
    if let Err(detail) = check_version_compatibility(
        VersionKind::PackFormat,
        manifest.pack_format_version(),
        pack_policy,
        M::PRODUCT,
    ) {
        return Err(ModError::new(id, MOD_MANIFEST_FILE, detail));
    }
    for dep in manifest.dependencies() {
        if !is_valid_mod_id(dep) {
            return Err(ModError::new(
                id,
                MOD_MANIFEST_FILE,
                format!(
                    "invalid dependency mod id {dep:?}: use 1..=64 ASCII lowercase letters, digits, '-' or '_'"
                ),
            ));
        }
        if dep == id {
            return Err(ModError::new(
                id,
                MOD_MANIFEST_FILE,
                format!("mod `{id}` cannot depend on itself"),
            ));
        }
    }
    manifest
        .validate_extensions()
        .map_err(|detail| ModError::new(id, MOD_MANIFEST_FILE, detail))
}

/// Checks whether `id` is a safe, portable mod slug across Unix and Windows.
#[must_use]
pub fn is_valid_mod_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !is_windows_reserved_name(id)
}

/// Reserved Windows DOS device names (`CON`, `PRN`, `AUX`, `NUL`,
/// `COM1`..`COM9`, `LPT1`..`LPT9`), disallowed as mod IDs for portability.
pub const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Whether `name` is a reserved Windows DOS device name (`CON`, `PRN`, `AUX`,
/// `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`), which cannot be used reliably as a
/// file or directory name on Windows.
#[must_use]
pub fn is_windows_reserved_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    WINDOWS_RESERVED_NAMES.contains(&lower.as_str())
}

/// Declares a game's `mod.json` type: the shared fields followed by the
/// game's own fields, as one `serde`/`schemars` struct that rejects unknown
/// keys. The type must also implement [`ManifestFormat`]; the macro
/// implements [`Manifest`] and adds `new`, `validate` and
/// `validate_with_policies`.
///
/// Every extra field needs `#[serde(default)]` (and a `Default` type) so a
/// manifest without it still loads. The calling crate depends on `serde` and
/// `schemars`.
///
/// ```ignore
/// kit_pack::mod_manifest! {
///     /// Metadata stored in `<mod-dir>/mod.json`.
///     pub struct ModManifest {
///         /// Optional starting room.
///         #[serde(default, skip_serializing_if = "Option::is_none")]
///         pub entry_room: Option<u16>,
///     }
/// }
/// ```
#[macro_export]
macro_rules! mod_manifest {
    (
        $(#[$struct_meta:meta])*
        $vis:vis struct $name:ident {
            $(
                $(#[$field_meta:meta])*
                $field_vis:vis $field:ident : $ty:ty
            ),* $(,)?
        }
    ) => {
        $(#[$struct_meta])*
        #[derive(
            Debug, Clone, PartialEq, Eq, ::serde::Serialize, ::serde::Deserialize,
            ::schemars::JsonSchema,
        )]
        #[serde(deny_unknown_fields)]
        $vis struct $name {
            /// Mod manifest format version; checked against [`MOD_FORMAT_COMPATIBILITY`].
            pub format_version: u32,
            /// Stable slug (`[a-z0-9_-]`), used for load ordering and error reporting.
            pub id: String,
            /// Human-readable display name.
            pub name: String,
            /// Mod version string (for display and sharing).
            pub version: String,
            /// Optional author attribution.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub author: Option<String>,
            /// Optional short summary of what the mod changes.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub description: Option<String>,
            /// Target runtime pack format version; checked against [`PACK_FORMAT_COMPATIBILITY`].
            #[serde(default = "__kit_pack_default_pack_format_version")]
            pub pack_format_version: u32,
            /// Sort key relative to other mods (lower loads earlier; ties break by `id`).
            #[serde(default = "__kit_pack_default_order")]
            pub order: i32,
            /// Whether directory discovery loads this mod automatically.
            #[serde(default = "__kit_pack_default_enabled")]
            pub enabled: bool,
            /// Optional prerequisite mod IDs that must be enabled and loaded before this mod.
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            pub dependencies: Vec<String>,
            /// Whether this mod acts as a total conversion replacing the retail base adventure flow.
            #[serde(default, skip_serializing_if = "__kit_pack_is_false")]
            pub replaces_base: bool,
            $(
                $(#[$field_meta])*
                $field_vis $field: $ty,
            )*
        }

        const fn __kit_pack_default_pack_format_version() -> u32 {
            <$name as $crate::ManifestFormat>::PACK_FORMAT_COMPATIBILITY.current
        }

        const fn __kit_pack_default_order() -> i32 {
            $crate::manifest::defaults::order()
        }

        const fn __kit_pack_default_enabled() -> bool {
            $crate::manifest::defaults::enabled()
        }

        const fn __kit_pack_is_false(value: &bool) -> bool {
            $crate::manifest::defaults::is_false(value)
        }

        impl $name {
            /// Constructs a valid manifest with the current format versions,
            /// order 100, `enabled: true`, and every extra field at its default.
            #[must_use]
            pub fn new(
                id: impl Into<String>,
                name: impl Into<String>,
                version: impl Into<String>,
            ) -> Self {
                Self {
                    format_version:
                        <$name as $crate::ManifestFormat>::MOD_FORMAT_COMPATIBILITY.current,
                    id: id.into(),
                    name: name.into(),
                    version: version.into(),
                    author: None,
                    description: None,
                    pack_format_version: __kit_pack_default_pack_format_version(),
                    order: $crate::manifest::defaults::order(),
                    enabled: true,
                    dependencies: Vec::new(),
                    replaces_base: false,
                    $( $field: Default::default(), )*
                }
            }

            /// Validates the manifest against this build's compatibility windows.
            pub fn validate(
                &self,
                manifest_path: &::std::path::Path,
            ) -> Result<(), $crate::ModError> {
                self.validate_with_policies(
                    manifest_path,
                    <$name as $crate::ManifestFormat>::MOD_FORMAT_COMPATIBILITY,
                    <$name as $crate::ManifestFormat>::PACK_FORMAT_COMPATIBILITY,
                )
            }

            /// Validates the manifest against explicit format-version policies.
            pub fn validate_with_policies(
                &self,
                manifest_path: &::std::path::Path,
                mod_policy: $crate::VersionCompatibilityPolicy,
                pack_policy: $crate::VersionCompatibilityPolicy,
            ) -> Result<(), $crate::ModError> {
                $crate::validate_manifest(self, manifest_path, mod_policy, pack_policy)
            }
        }

        impl $crate::Manifest for $name {
            const KEYS: &'static [&'static str] = &[
                "format_version",
                "id",
                "name",
                "version",
                "author",
                "description",
                "pack_format_version",
                "order",
                "enabled",
                "dependencies",
                "replaces_base",
                $( stringify!($field), )*
            ];

            fn id(&self) -> &str {
                &self.id
            }
            fn name(&self) -> &str {
                &self.name
            }
            fn version(&self) -> &str {
                &self.version
            }
            fn format_version(&self) -> u32 {
                self.format_version
            }
            fn pack_format_version(&self) -> u32 {
                self.pack_format_version
            }
            fn order(&self) -> i32 {
                self.order
            }
            fn enabled(&self) -> bool {
                self.enabled
            }
            fn set_enabled(&mut self, enabled: bool) {
                self.enabled = enabled;
            }
            fn dependencies(&self) -> &[String] {
                &self.dependencies
            }
            fn replaces_base(&self) -> bool {
                self.replaces_base
            }
            fn inherit_from(&mut self, existing: &Self) {
                if self.dependencies.is_empty() {
                    self.dependencies = existing.dependencies.clone();
                }
                if !self.replaces_base {
                    self.replaces_base = existing.replaces_base;
                }
                <$name as $crate::ManifestFormat>::inherit_extensions(self, existing);
            }
        }
    };
}
