//! PSIV's pack on reborn-kit: the type model ([`pack_spec`]) and the
//! placement of every document ([`content_spec`]).
//!
//! Each document's kit type is derived from the serde type `psiv-data`
//! decodes it with ([`derive`]), then [`tables`] says which lists are keyed
//! tables, grids or builder-written fields. The kit owns merging, `$add` and
//! `$delete`, shape errors with locations, conflicts and patch schemas;
//! PSIV's own rules run on the composed pack ([`crate::mods::validate`]).

pub mod codecs;
mod derive;
pub(crate) mod tables;

use codecs::{DialogueCodec, PaletteCodec};
use kit_pack::content::{ContentSpec, Site, SiteStep};
use kit_pack::num::FloatPolicy;
use kit_pack::ty::{DocSpec, Extras, Layout, PackSpec, Ty};
use schemars::JsonSchema;
use std::collections::BTreeMap;
use std::sync::OnceLock;
pub(crate) use tables::{AUDIO_CUES, MAPS, RULES, SPRITES, THEMES};

/// Pack directory holding mod-authored scene programs (an overlay's extra
/// directory, read by [`crate::mods::scenes`]).
pub const SCENES_DIR: &str = "scenes";

type Derive = fn() -> Result<Ty, Vec<String>>;

fn of<T: JsonSchema>() -> Derive {
    derive::derived::<T>
}

/// A document two serde types each read part of.
fn both<A: JsonSchema, B: JsonSchema>() -> Derive {
    || {
        let a = derive::derived::<A>()?;
        let b = derive::derived::<B>()?;
        derive::union(a, b).map_err(|e| vec![e])
    }
}

/// Every single-file document: `(pack path, its type)`. The pack path is
/// also the document's name.
pub(crate) fn files() -> [(&'static str, Derive); 34] {
    use crate::battle;
    [
        ("manifest.json", of::<crate::manifest::Manifest>()),
        ("battle/enemies.json", of::<battle::EnemiesFile>()),
        ("battle/equipment.json", of::<battle::EquipmentFile>()),
        ("battle/characters.json", of::<battle::CharactersFile>()),
        ("battle/abilities.json", of::<battle::AbilitiesFile>()),
        ("battle/formations.json", of::<battle::FormationsFile>()),
        ("battle/levels.json", of::<battle::LevelsFile>()),
        (
            "battle/enemy_animations.json",
            of::<battle::EnemyAnimationsFile>(),
        ),
        (
            "battle/art/backgrounds.json",
            both::<battle::backgrounds::File, battle::BackgroundArtFile>(),
        ),
        (
            "battle/art/characters.json",
            of::<battle::CharacterArtFile>(),
        ),
        ("battle/art/command_ui.json", of::<battle::CommandUiArt>()),
        (
            "battle/art/damage_digits.json",
            of::<battle::DamageDigitArt>(),
        ),
        ("battle/art/enemies.json", of::<battle::EnemyArtFile>()),
        (
            "battle/art/enemy_attacks.json",
            of::<battle::EnemyAttackArtFile>(),
        ),
        (
            "battle/art/enemy_overlays.json",
            of::<battle::EnemyOverlayFile>(),
        ),
        ("battle/art/fusion.json", of::<battle::FusionArt>()),
        ("dialogue/trees.json", of::<crate::dialogue::TreeFile>()),
        ("dialogue/font.json", of::<crate::dialogue::FontFile>()),
        (
            "dialogue/portraits.json",
            of::<crate::dialogue::PortraitFile>(),
        ),
        ("dialogue/window.json", of::<crate::dialogue::WindowFile>()),
        ("shops.json", of::<crate::shops::ShopData>()),
        ("sound/index.json", of::<crate::sound::schema::IndexFile>()),
        (
            "sound/driver.json",
            of::<crate::sound::schema::DriverFile>(),
        ),
        ("sound/music.json", of::<crate::sound::schema::MusicFile>()),
        ("sound/sfx.json", of::<crate::sound::schema::SfxFile>()),
        ("game_start.json", of::<crate::new_game::File>()),
        ("guild/guild.json", of::<crate::guild::GuildJson>()),
        ("fifth/fifth.json", of::<crate::fifth::FifthJson>()),
        ("travel.json", of::<crate::travel::TravelData>()),
        (
            "ship_menu/ship_menu.json",
            of::<crate::ship_menu::ShipMenuJson>(),
        ),
        (
            "title/sound_test.json",
            of::<crate::sound_test::SoundTestFile>(),
        ),
        (
            "title/palette_cycle.json",
            of::<crate::title::TitlePaletteCycleFile>(),
        ),
        (
            "presentation/panels.json",
            of::<crate::presentation::manifest::PanelManifest>(),
        ),
        (
            "presentation/credits.json",
            of::<crate::EndingCreditsAssets>(),
        ),
    ]
}

/// Documents a root pack may leave out, so a synthetic test pack need not
/// carry them: the game runs without each one. Most loaders check for the
/// file or the manifest names it; the battle screen reads the four battle
/// art tables (`characters`, `enemies`, `enemy_attacks`, `enemy_overlays`)
/// when a battle opens and, without them, logs it and draws the battle
/// without that art (`psiv-godot` `BattleScreen::configure`).
const OPTIONAL: &[&str] = &[
    "battle/art/backgrounds.json",
    "battle/art/characters.json",
    "battle/art/command_ui.json",
    "battle/art/damage_digits.json",
    "battle/art/enemies.json",
    "battle/art/enemy_attacks.json",
    "battle/art/enemy_overlays.json",
    "game_start.json",
    "presentation/panels.json",
    "ship_menu/ship_menu.json",
    "shops.json",
    "sound/driver.json",
    "sound/index.json",
    "sound/music.json",
    "sound/sfx.json",
    "title/palette_cycle.json",
    "title/sound_test.json",
    "travel.json",
];

/// The document families: `(spec name, directory, member type)`. Each
/// `*.json` file under the directory is its own document, named by its
/// pack path.
pub(crate) fn families() -> [(&'static str, &'static str, Derive); 5] {
    [
        (MAPS, "maps", of::<crate::map::MapRecord>()),
        (SPRITES, "sprites", of::<crate::sprites::SheetFile>()),
        (RULES, "rules", of::<crate::mods::rules::RulesDocument>()),
        (
            THEMES,
            "themes",
            of::<crate::mods::presentation::ThemeDocWire>(),
        ),
        (
            AUDIO_CUES,
            "audio_cues",
            of::<crate::mods::presentation::AudioCuesDocWire>(),
        ),
    ]
}

/// One document's type model.
fn doc_spec(name: &str, derive: Derive) -> Result<DocSpec, Vec<String>> {
    let mut root = derive().map_err(|floats| vec![format!("{name}: floats at {floats:?}")])?;
    tables::annotate(name, &mut root)?;
    if name == "manifest.json"
        && let Ty::Struct(st) = &mut root
    {
        // The build record: what the builder read and wrote, never a mod's.
        for field in st.fields.values_mut() {
            field.access = kit_pack::ty::Access::ReadOnly;
        }
    }
    Ok(DocSpec {
        root,
        floats: FloatPolicy::Disallow,
        layout: Layout::File,
        // The builder records provenance (source offsets, retail ids) the
        // game never reads: a root keeps it verbatim, while overlays stay
        // strict and can never write it.
        extras: Extras::KeepFromRoot,
    })
}

fn build_pack_spec() -> Result<PackSpec, String> {
    let mut docs = BTreeMap::new();
    let mut errors = Vec::new();
    let every = files()
        .into_iter()
        .chain(families().map(|(name, _, derive)| (name, derive)));
    for (name, derive) in every {
        match doc_spec(name, derive) {
            Ok(spec) => {
                docs.insert(name.to_owned(), spec);
            }
            Err(e) => errors.extend(e),
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    Ok(PackSpec {
        docs,
        budgets: Vec::new(),
    })
}

fn build_content_spec() -> Result<ContentSpec, String> {
    let mut builder = ContentSpec::builder(build_pack_spec()?);
    for (name, _) in files() {
        builder = builder.file(name, name);
    }
    for (name, dir, _) in families() {
        builder = builder.each_file(name, dir, "json");
    }
    for name in OPTIONAL {
        builder = builder.optional(name);
    }
    let trees = "dialogue/trees.json";
    let field = |name: &str| SiteStep::Field(name.to_owned());
    builder
        .codec(
            Site::NestedRows {
                doc: trees.to_owned(),
                path: vec![field("trees"), SiteStep::Row, field("entries")],
            },
            DialogueCodec,
        )
        .codec(
            Site::NestedRows {
                doc: trees.to_owned(),
                path: vec![field("system_messages"), field("messages")],
            },
            DialogueCodec,
        )
        .codec(Site::Root(MAPS.to_owned()), PaletteCodec)
        .lazy(MAPS)
        .open_family(MAPS)
        .optional(SPRITES)
        .open_family(RULES)
        .optional(RULES)
        .open_family(THEMES)
        .optional(THEMES)
        .presentation_only(THEMES)
        .open_family(AUDIO_CUES)
        .optional(AUDIO_CUES)
        .presentation_only(AUDIO_CUES)
        .extra_dir(SCENES_DIR)
        .build()
        .map_err(|e| e.to_string())
}

/// PSIV's type model of every document.
///
/// # Panics
///
/// Never in a shipped build: the spec is fixed, and `spec_builds` builds it.
#[must_use]
pub fn pack_spec() -> &'static PackSpec {
    content_spec().pack()
}

/// Where every document lives in a pack, which load lazily, and which
/// overlay directories pass through to the game.
///
/// # Panics
///
/// Never in a shipped build: the spec is fixed, and `spec_builds` builds it.
#[must_use]
pub fn content_spec() -> &'static ContentSpec {
    static SPEC: OnceLock<ContentSpec> = OnceLock::new();
    SPEC.get_or_init(|| match build_content_spec() {
        Ok(spec) => spec,
        Err(e) => panic!("PSIV's content spec is invalid: {e}"),
    })
}

#[cfg(test)]
mod tests;
