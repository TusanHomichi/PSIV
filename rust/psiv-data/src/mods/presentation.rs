//! Presentation-only mod assets and data: `themes/*.json`, `audio_cues/*.json`,
//! and `.wgsl` shader overrides built on `kit-ui`.
//!
//! All three families are strictly presentation-only so art/theme/shader/audio
//! overlays preserve `SaveScope::Vanilla`.

use super::ModError;
use super::wgsl_interface::validate_psiv_wgsl_interface;
use kit_diag::SourceMap;
use kit_pack::error::Seg;
use kit_pack::key::Key;
use kit_pack::provenance::Ledger;
use kit_pack::{Content, KitPackError, KitPackErrorKind, PackId, RelPath, SemanticClaim};
use kit_ui::{
    AudioBus, AudioCueLimits, AudioCueSpec, AudioCueTable, Rgba8, ShaderDiagnostic, ShaderError,
    ShaderLimits, ShaderRegistry, ShaderSlotSpec, ShaderStage, ThemeLimits, ThemeRegistry,
    ThemeSpec,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Shader slot identifier for the fullscreen CRT / post-processing overlay.
pub const SLOT_POST_CRT: &str = "post.crt";
/// Shader slot identifier for the battle presentation overlay.
pub const SLOT_BATTLE_OVERLAY: &str = "battle.overlay";

/// Pack-relative asset path for `post.crt` WGSL overrides.
pub const SHADER_PATH_POST_CRT: &str = "shaders/post.crt.wgsl";
/// Pack-relative asset path for `battle.overlay` WGSL overrides.
pub const SHADER_PATH_BATTLE_OVERLAY: &str = "shaders/battle.overlay.wgsl";

/// Built-in transparent passthrough fragment shader for optional mod overlay
/// slots (never activates unless a validated mod override is installed).
pub const BUILTIN_MOD_OVERLAY_WGSL: &str = "\
struct ModOverlayUniform {
    dims: vec4<f32>,
    params: vec4<f32>,
}
@group(2) @binding(0) var<uniform> overlay: ModOverlayUniform;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let _dims = overlay.dims;
    let _pos = pos;
    return vec4<f32>(0.0, 0.0, 0.0, 0.0);
}
";

/// Wire representation of `themes/*.json` (presentation-only open family) with
/// `JsonSchema` support.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ThemeDocWire {
    /// Named color tokens (`#RRGGBB` or `#RRGGBBAA`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub colors: BTreeMap<String, String>,
    /// Named spacing metrics in logical pixels.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub spacing: BTreeMap<String, u16>,
    /// Named border widths/radii in logical pixels.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub borders: BTreeMap<String, u16>,
    /// Named font asset stems for `UiTrustZone::Moddable` UI.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fonts: BTreeMap<String, String>,
}

/// Wire representation of `kit_ui::AudioBus` with `JsonSchema` support.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AudioBusWire {
    /// Background music track.
    Music,
    /// Short sound effect.
    Sfx,
    /// Voice/dialogue clip.
    Voice,
    /// Ambient environment loop.
    Ambient,
    /// UI navigation/confirmation feedback.
    Ui,
}

impl From<AudioBusWire> for AudioBus {
    fn from(value: AudioBusWire) -> Self {
        match value {
            AudioBusWire::Music => Self::Music,
            AudioBusWire::Sfx => Self::Sfx,
            AudioBusWire::Voice => Self::Voice,
            AudioBusWire::Ambient => Self::Ambient,
            AudioBusWire::Ui => Self::Ui,
        }
    }
}

/// Wire representation of one logical audio cue in `audio_cues/*.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioCueSpecWire {
    /// Target mixing bus.
    pub bus: AudioBusWire,
    /// Primary logical asset stem without extension (e.g. `"audio/bgm/title"`).
    pub asset_stem: String,
    /// Gain percentage (`100` = unity gain, `0..=200`).
    #[serde(default = "default_volume_pct")]
    pub volume_pct: u16,
    /// Pitch shift in cents (`-1200..=1200`).
    #[serde(default)]
    pub pitch_cents: i16,
    /// Whether playback loops.
    #[serde(default)]
    pub looping: bool,
    /// Optional fallback asset stem when `asset_stem` is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_stem: Option<String>,
}

const fn default_volume_pct() -> u16 {
    100
}

impl AudioCueSpecWire {
    /// Converts to `kit_ui::AudioCueSpec`.
    #[must_use]
    pub fn to_kit_spec(&self) -> AudioCueSpec {
        AudioCueSpec {
            bus: self.bus.into(),
            asset_stem: self.asset_stem.clone(),
            volume_pct: self.volume_pct,
            pitch_cents: self.pitch_cents,
            looping: self.looping,
            fallback_stem: self.fallback_stem.clone(),
        }
    }
}

/// Wire representation of `audio_cues/*.json` (presentation-only open family)
/// with `JsonSchema` support.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioCuesDocWire {
    /// Logical audio cue definitions keyed by cue id (`bgm.title`, `sfx.0xB5`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cues: BTreeMap<String, AudioCueSpecWire>,
}

/// PSIV's default [`ThemeSpec`] for [`kit_ui::UiTrustZone::Moddable`] HUD chrome.
///
/// Intentionally empty so unmodified sessions fall back directly to the exact
/// shell constants in `bevy/src/shell/theme.rs` with zero color drift.
#[must_use]
pub fn psiv_default_moddable_theme() -> ThemeSpec {
    ThemeSpec::default()
}

/// PSIV's immutable [`ThemeSpec`] for [`kit_ui::UiTrustZone::TrustedOverlay`]
/// screens (recovery screen, mod manager, pause drawer, options, error toasts).
///
/// Built-in font handles are always used on trusted overlays (`fonts` is empty).
#[must_use]
pub fn psiv_trusted_overlay_theme() -> ThemeSpec {
    let mut colors = BTreeMap::new();
    colors.insert("panel.bg".to_owned(), Rgba8::new(10, 15, 28, 240));
    colors.insert("panel.border".to_owned(), Rgba8::new(82, 115, 173, 122));
    colors.insert("text.primary".to_owned(), Rgba8::new(245, 250, 255, 255));
    colors.insert("text.error".to_owned(), Rgba8::new(255, 122, 122, 255));
    colors.insert("focus.border".to_owned(), Rgba8::new(115, 199, 255, 242));
    ThemeSpec {
        colors,
        spacing: BTreeMap::new(),
        borders: BTreeMap::new(),
        fonts: BTreeMap::new(),
    }
}

/// Builds PSIV's default [`ShaderRegistry`] with built-in passthrough fallbacks.
#[must_use]
pub fn psiv_default_shader_registry() -> ShaderRegistry {
    let mut registry = ShaderRegistry::new();
    for slot_id in [SLOT_POST_CRT, SLOT_BATTLE_OVERLAY] {
        registry.register_slot(ShaderSlotSpec {
            slot_id: slot_id.to_owned(),
            stage: ShaderStage::FragmentPostProcess,
            fragment_entry: "fs_main".to_owned(),
            vertex_entry: None,
            builtin_wgsl: BUILTIN_MOD_OVERLAY_WGSL.to_owned(),
        });
    }
    registry
}

/// Validated mount-time presentation overrides compiled from `themes/*.json`,
/// `audio_cues/*.json`, and `shaders/*.wgsl`.
#[derive(Debug, Clone)]
pub struct CompiledPresentation {
    /// Merged mod theme overlay (empty when unmodified).
    pub theme: ThemeSpec,
    /// Merged logical audio cue routing table (empty when unmodified).
    pub audio_cues: AudioCueTable,
    /// Statically validated WGSL shader registry with built-in fallbacks.
    pub shaders: ShaderRegistry,
    /// Additional shader diagnostics from I/O, size-cap, or UTF-8 decode
    /// failures (preserved verbatim without fabricating NUL strings).
    pub shader_read_diagnostics: Vec<ShaderDiagnostic>,
}

impl Default for CompiledPresentation {
    fn default() -> Self {
        Self {
            theme: ThemeSpec::default(),
            audio_cues: AudioCueTable::default(),
            shaders: psiv_default_shader_registry(),
            shader_read_diagnostics: Vec::new(),
        }
    }
}

impl PartialEq for CompiledPresentation {
    fn eq(&self, other: &Self) -> bool {
        self.theme == other.theme
            && self.audio_cues == other.audio_cues
            && self.shader_read_diagnostics == other.shader_read_diagnostics
            && self.shaders.diagnostics() == other.shaders.diagnostics()
            && self.shaders.resolve(SLOT_POST_CRT) == other.shaders.resolve(SLOT_POST_CRT)
            && self.shaders.resolve(SLOT_BATTLE_OVERLAY)
                == other.shaders.resolve(SLOT_BATTLE_OVERLAY)
    }
}

impl Eq for CompiledPresentation {}

impl CompiledPresentation {
    /// Returns every shader diagnostic (both read/size/UTF-8 failures and
    /// static WGSL validation failures).
    #[must_use]
    pub fn all_shader_diagnostics(&self) -> Vec<ShaderDiagnostic> {
        let mut out = self.shader_read_diagnostics.clone();
        out.extend(self.shaders.diagnostics().iter().cloned());
        out
    }

    /// Whether no theme tokens, audio cues, or shader overrides are active.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.theme == ThemeSpec::default()
            && self.audio_cues.cues.is_empty()
            && self
                .shaders
                .resolve(SLOT_POST_CRT)
                .is_none_or(|s| s.owner.is_none())
            && self
                .shaders
                .resolve(SLOT_BATTLE_OVERLAY)
                .is_none_or(|s| s.owner.is_none())
            && self.shader_read_diagnostics.is_empty()
            && self.shaders.diagnostics().is_empty()
    }
}

fn layer_from_mod_ix(mod_ix: Option<u32>) -> usize {
    mod_ix.map_or(0, |ix| ix as usize + 1)
}

fn slot_layer(ledger: Option<&Ledger>, doc: &str, field: &str, key: &str) -> usize {
    let Some(ledger) = ledger else {
        return 0;
    };
    let path = [
        Seg::Doc(doc.to_owned()),
        Seg::Field(field.to_owned()),
        Seg::Key(Key::str(key)),
    ];
    layer_from_mod_ix(ledger.last_writer_within(&path))
}

fn atomic_cue_layer(content: &Content, doc: &str, cue_id: &str) -> Result<usize, ModError> {
    let Some(ledger) = content.ledger() else {
        return Ok(0);
    };
    let row_path = [
        Seg::Doc(doc.to_owned()),
        Seg::Field("cues".to_owned()),
        Seg::Key(Key::str(cue_id)),
    ];
    let mut owners = BTreeSet::new();
    for sub in [
        "bus",
        "asset_stem",
        "volume_pct",
        "pitch_cents",
        "looping",
        "fallback_stem",
    ] {
        let mut p = row_path.to_vec();
        p.push(Seg::Field(sub.to_owned()));
        owners.insert(layer_from_mod_ix(ledger.last_writer(&p)));
    }
    owners.insert(layer_from_mod_ix(ledger.last_writer_within(&row_path)));
    if owners.len() > 1 {
        let earlier = owners.iter().copied().next().unwrap_or(0);
        let later = owners.iter().copied().next_back().unwrap_or(earlier);
        let earlier_id = content.layer_id(earlier).map_or("root", PackId::as_str);
        let later_id = content.layer_id(later).map_or("mods", PackId::as_str);
        return Err(ModError::new(
            later_id,
            doc,
            format!(
                "split ownership on `cues.{cue_id}` between `{earlier_id}` and `{later_id}`; replace the entire cue entry atomically"
            ),
        ));
    }
    Ok(owners.into_iter().next().unwrap_or(0))
}

/// Compiles and validates `themes/*.json`, `audio_cues/*.json`, and
/// `shaders/*.wgsl` from mounted `content`.
pub(super) fn compile_mounted_presentation(
    content: &Content,
    sources: &SourceMap,
) -> Result<CompiledPresentation, ModError> {
    let layer_count = content.layer_count();
    let mut layer_packs = Vec::with_capacity(layer_count);
    for layer in 0..layer_count {
        let id = content
            .layer_id(layer)
            .ok_or_else(|| ModError::new("mods", "presentation", "missing mounted layer id"))?
            .clone();
        layer_packs.push(id);
    }

    let theme = compile_themes(content, sources, &layer_packs)?;
    let audio_cues = compile_audio_cues(content, sources, &layer_packs)?;
    let (shaders, shader_read_diagnostics) = compile_shaders(content);

    Ok(CompiledPresentation {
        theme,
        audio_cues,
        shaders,
        shader_read_diagnostics,
    })
}

fn compile_themes(
    content: &Content,
    sources: &SourceMap,
    layer_packs: &[PackId],
) -> Result<ThemeSpec, ModError> {
    let mut theme_docs: Vec<String> = content
        .doc_names()
        .filter(|(name, composed)| {
            *composed && name.starts_with("themes/") && name.ends_with(".json")
        })
        .map(|(name, _)| name.to_owned())
        .collect();
    theme_docs.sort();
    if theme_docs.is_empty() {
        return Ok(ThemeSpec::default());
    }

    enum ThemeClaimKind {
        Color(String, String, usize, String),
        Spacing(String, u16, usize, String),
        Border(String, u16, usize, String),
        Font(String, String, usize, String),
    }

    let mut claims = Vec::new();
    let mut entries = Vec::new();

    for doc in &theme_docs {
        let parsed: ThemeDocWire = content
            .decode_as(doc)
            .map_err(|err| ModError::from_kit(&err, "mods", sources))?;

        for (key, hex) in parsed.colors {
            let layer = slot_layer(content.ledger(), doc, "colors", &key);
            let canonical = serde_json::to_vec(&hex)
                .map_err(|e| ModError::new(layer_packs[layer].as_str(), doc, e.to_string()))?;
            claims.push(SemanticClaim::from_bytes(
                format!("theme.color:{key}"),
                layer,
                format!("{doc}#colors/{key}"),
                &canonical,
            ));
            entries.push(ThemeClaimKind::Color(key, hex, layer, doc.clone()));
        }
        for (key, val) in parsed.spacing {
            let layer = slot_layer(content.ledger(), doc, "spacing", &key);
            let canonical = serde_json::to_vec(&val)
                .map_err(|e| ModError::new(layer_packs[layer].as_str(), doc, e.to_string()))?;
            claims.push(SemanticClaim::from_bytes(
                format!("theme.spacing:{key}"),
                layer,
                format!("{doc}#spacing/{key}"),
                &canonical,
            ));
            entries.push(ThemeClaimKind::Spacing(key, val, layer, doc.clone()));
        }
        for (key, val) in parsed.borders {
            let layer = slot_layer(content.ledger(), doc, "borders", &key);
            let canonical = serde_json::to_vec(&val)
                .map_err(|e| ModError::new(layer_packs[layer].as_str(), doc, e.to_string()))?;
            claims.push(SemanticClaim::from_bytes(
                format!("theme.border:{key}"),
                layer,
                format!("{doc}#borders/{key}"),
                &canonical,
            ));
            entries.push(ThemeClaimKind::Border(key, val, layer, doc.clone()));
        }
        for (key, stem) in parsed.fonts {
            let layer = slot_layer(content.ledger(), doc, "fonts", &key);
            let canonical = serde_json::to_vec(&stem)
                .map_err(|e| ModError::new(layer_packs[layer].as_str(), doc, e.to_string()))?;
            claims.push(SemanticClaim::from_bytes(
                format!("theme.font:{key}"),
                layer,
                format!("{doc}#fonts/{key}"),
                &canonical,
            ));
            entries.push(ThemeClaimKind::Font(key, stem, layer, doc.clone()));
        }
    }

    let resolution = content.classify_semantic_resources(&claims);
    if let Some(first) = resolution.errors.first() {
        return Err(semantic_error(first, &resolution.errors, sources));
    }

    let mut theme = ThemeSpec::default();
    let mut color_sources: BTreeMap<String, (PackId, String)> = BTreeMap::new();
    let mut spacing_sources: BTreeMap<String, (PackId, String)> = BTreeMap::new();
    let mut border_sources: BTreeMap<String, (PackId, String)> = BTreeMap::new();
    let mut font_sources: BTreeMap<String, (PackId, String)> = BTreeMap::new();

    for winner in resolution.winners.values() {
        match &entries[winner.claim_index] {
            ThemeClaimKind::Color(key, hex, layer, doc) => {
                let pack = &layer_packs[*layer];
                let rgba = Rgba8::parse_hex(hex).map_err(|err| {
                    ModError::new(pack.as_str(), doc, format!("theme color `{key}`: {err}"))
                })?;
                theme.colors.insert(key.clone(), rgba);
                color_sources.insert(key.clone(), (pack.clone(), doc.clone()));
            }
            ThemeClaimKind::Spacing(key, val, layer, doc) => {
                theme.spacing.insert(key.clone(), *val);
                spacing_sources.insert(key.clone(), (layer_packs[*layer].clone(), doc.clone()));
            }
            ThemeClaimKind::Border(key, val, layer, doc) => {
                theme.borders.insert(key.clone(), *val);
                border_sources.insert(key.clone(), (layer_packs[*layer].clone(), doc.clone()));
            }
            ThemeClaimKind::Font(key, stem, layer, doc) => {
                theme.fonts.insert(key.clone(), stem.clone());
                font_sources.insert(key.clone(), (layer_packs[*layer].clone(), doc.clone()));
            }
        }
    }

    // Validate each theme category separately so error attribution never
    // guesses category by key/value collision, and aggregate count-limit errors
    // name every contributing pack in that category.
    let limits = ThemeLimits::default();
    validate_theme_category(
        ThemeSpec {
            colors: theme.colors.clone(),
            ..ThemeSpec::default()
        },
        &color_sources,
        &limits,
    )?;
    validate_theme_category(
        ThemeSpec {
            spacing: theme.spacing.clone(),
            ..ThemeSpec::default()
        },
        &spacing_sources,
        &limits,
    )?;
    validate_theme_category(
        ThemeSpec {
            borders: theme.borders.clone(),
            ..ThemeSpec::default()
        },
        &border_sources,
        &limits,
    )?;
    validate_theme_category(
        ThemeSpec {
            fonts: theme.fonts.clone(),
            ..ThemeSpec::default()
        },
        &font_sources,
        &limits,
    )?;

    // Also validate the merged default+overlay theme through ThemeRegistry.
    let mut registry =
        ThemeRegistry::new(psiv_trusted_overlay_theme(), psiv_default_moddable_theme());
    if let Err(errs) = registry.apply_mod_overlay(&theme, &limits) {
        let contributors = all_contributors([
            &color_sources,
            &spacing_sources,
            &border_sources,
            &font_sources,
        ]);
        let detail = format_theme_errors(&errs, &contributors);
        return Err(ModError::new("mods", "themes", detail));
    }

    Ok(theme)
}

fn validate_theme_category(
    spec: ThemeSpec,
    sources: &BTreeMap<String, (PackId, String)>,
    limits: &ThemeLimits,
) -> Result<(), ModError> {
    let Err(errs) = spec.validate(limits) else {
        return Ok(());
    };
    let contributors = all_contributors([sources]);
    let (pack_id, doc) = match &errs[0] {
        kit_ui::ThemeError::InvalidFontStem { key, .. }
        | kit_ui::ThemeError::MetricOutOfRange { key, .. }
        | kit_ui::ThemeError::InvalidTokenKey { key } => sources
            .get(key)
            .map_or(("mods", "themes"), |(p, d)| (p.as_str(), d.as_str())),
        kit_ui::ThemeError::LimitExceeded { .. } if contributors.len() == 1 => sources
            .values()
            .next()
            .map_or(("mods", "themes"), |(p, d)| (p.as_str(), d.as_str())),
        _ => ("mods", "themes"),
    };
    let detail = format_theme_errors(&errs, &contributors);
    Err(ModError::new(pack_id, doc, detail))
}

fn all_contributors<const N: usize>(maps: [&BTreeMap<String, (PackId, String)>; N]) -> Vec<&str> {
    let mut unique = BTreeSet::new();
    for map in maps {
        for (pack, _) in map.values() {
            unique.insert(pack.as_str());
        }
    }
    unique.into_iter().collect()
}

fn format_theme_errors(errs: &[kit_ui::ThemeError], contributors: &[&str]) -> String {
    let mut detail = errs
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    if errs
        .iter()
        .any(|e| matches!(e, kit_ui::ThemeError::LimitExceeded { .. }))
        && contributors.len() > 1
    {
        detail.push_str(&format!(
            " (contributing packs: {})",
            contributors.join(", ")
        ));
    }
    detail
}

fn compile_audio_cues(
    content: &Content,
    sources: &SourceMap,
    layer_packs: &[PackId],
) -> Result<AudioCueTable, ModError> {
    let mut cue_docs: Vec<String> = content
        .doc_names()
        .filter(|(name, composed)| {
            *composed && name.starts_with("audio_cues/") && name.ends_with(".json")
        })
        .map(|(name, _)| name.to_owned())
        .collect();
    cue_docs.sort();
    if cue_docs.is_empty() {
        return Ok(AudioCueTable::default());
    }

    let mut claims = Vec::new();
    let mut entries = Vec::new();

    for doc in &cue_docs {
        let parsed: AudioCuesDocWire = content
            .decode_as(doc)
            .map_err(|err| ModError::from_kit(&err, "mods", sources))?;
        for (cue_id, spec) in parsed.cues {
            let layer = atomic_cue_layer(content, doc, &cue_id)?;
            let canonical = serde_json::to_vec(&spec)
                .map_err(|e| ModError::new(layer_packs[layer].as_str(), doc, e.to_string()))?;
            claims.push(SemanticClaim::from_bytes(
                format!("audio_cue:{cue_id}"),
                layer,
                format!("{doc}#cues/{cue_id}"),
                &canonical,
            ));
            entries.push((cue_id, spec, layer, doc.clone()));
        }
    }

    let resolution = content.classify_semantic_resources(&claims);
    if let Some(first) = resolution.errors.first() {
        return Err(semantic_error(first, &resolution.errors, sources));
    }

    let mut table = AudioCueTable::default();
    let mut cue_sources: BTreeMap<String, (PackId, String)> = BTreeMap::new();
    for winner in resolution.winners.values() {
        let (cue_id, spec, layer, doc) = &entries[winner.claim_index];
        table.cues.insert(cue_id.clone(), spec.to_kit_spec());
        cue_sources.insert(cue_id.clone(), (layer_packs[*layer].clone(), doc.clone()));
    }

    if let Err(errs) = table.validate(&AudioCueLimits::default()) {
        let first = &errs[0];
        let (pack_id, doc) = match first {
            kit_ui::AudioCueError::InvalidCueId { cue_id }
            | kit_ui::AudioCueError::InvalidAssetStem { cue_id, .. }
            | kit_ui::AudioCueError::VolumeOutOfRange { cue_id, .. }
            | kit_ui::AudioCueError::PitchOutOfRange { cue_id, .. } => cue_sources
                .get(cue_id)
                .map_or(("mods", "audio_cues"), |(p, d)| (p.as_str(), d.as_str())),
            _ => cue_sources
                .values()
                .next()
                .map_or(("mods", "audio_cues"), |(p, d)| (p.as_str(), d.as_str())),
        };
        let detail = errs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        return Err(ModError::new(pack_id, doc, detail));
    }

    Ok(table)
}

fn compile_shaders(content: &Content) -> (ShaderRegistry, Vec<ShaderDiagnostic>) {
    let mut registry = psiv_default_shader_registry();
    let mut read_diagnostics = Vec::new();
    let limits = ShaderLimits::default();

    for (slot_id, rel_str) in [
        (SLOT_POST_CRT, SHADER_PATH_POST_CRT),
        (SLOT_BATTLE_OVERLAY, SHADER_PATH_BATTLE_OVERLAY),
    ] {
        let Ok(rel) = RelPath::parse(rel_str) else {
            continue;
        };
        let Some(asset) = content.asset(&rel) else {
            continue;
        };
        let owner = asset.pack.clone();
        // Read each shader file ONCE through BoundedPackSource (64 KiB cap).
        let bytes = match asset.read() {
            Ok(bytes) => bytes,
            Err(err) => {
                read_diagnostics.push(ShaderDiagnostic {
                    slot_id: slot_id.to_owned(),
                    owner,
                    errors: vec![ShaderError::MalformedSource {
                        reason: format!("failed to read `{rel_str}`: {err}"),
                    }],
                });
                continue;
            }
        };
        let source = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(err) => {
                read_diagnostics.push(ShaderDiagnostic {
                    slot_id: slot_id.to_owned(),
                    owner,
                    errors: vec![ShaderError::MalformedSource {
                        reason: format!("`{rel_str}` is not valid UTF-8: {err}"),
                    }],
                });
                continue;
            }
        };
        if registry
            .apply_override(slot_id, owner, source.clone(), &limits)
            .is_ok_and(|accepted| accepted)
            && let Err(reason) = validate_psiv_wgsl_interface(slot_id, &source)
        {
            let _ = registry.mark_compile_failed(slot_id, reason);
        }
    }

    (registry, read_diagnostics)
}

fn semantic_error(first: &KitPackError, all: &[KitPackError], sources: &SourceMap) -> ModError {
    let (mod_id, file) = match first.kind.as_ref() {
        KitPackErrorKind::SemanticConflict(c) => (c.later.as_str(), c.later_source.as_str()),
        KitPackErrorKind::SemanticDuplicate(d) => (d.pack.as_str(), d.later_source.as_str()),
        _ => {
            let base = ModError::from_kit(first, "mods", sources);
            if all.len() == 1 {
                return base;
            }
            let report = kit_pack::Report {
                errors: all.to_vec(),
            };
            return ModError::new(base.mod_id, base.file, report.render(sources).trim_end());
        }
    };
    let detail = if all.len() == 1 {
        first.to_string()
    } else {
        all.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    };
    ModError::new(mod_id, file, detail)
}
