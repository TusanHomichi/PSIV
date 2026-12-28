use super::*;
use crate::install::{IgnoredModSource, resolve_mod_source};
use crate::test_support::{install_mod, install_mod_with, sandbox_with_mods};
use kit_pack::ModEntry;
use serde_json::json;
use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;

fn entries(list: &[(&str, bool)]) -> ModSettings {
    ModSettings {
        root: None,
        entries: list
            .iter()
            .map(|(id, enabled)| ModEntry {
                id: PackId::new(id).unwrap(),
                enabled: *enabled,
            })
            .collect(),
    }
}

fn loaded(boot: &ModBoot) -> Vec<&str> {
    boot.overlay
        .active_packs()
        .iter()
        .map(|p| p.id.as_str())
        .collect()
}

fn boot_with(
    install: &Install,
    base: &Path,
    source: ModSourceMode,
    saved: &ModSettings,
) -> Result<ModBoot, Box<ModBootFailure>> {
    boot(source, folder_catalog(install, base), base, saved)
}

#[test]
fn the_source_follows_psiv_mods_and_the_session_bypass() {
    let (_scratch, install, base, mods) = sandbox_with_mods("boot-sources", &[]);
    let mod_a = install_mod(&mods, "explicit-a", &[]);
    install_mod(&mods, "explicit-b", &[]);
    let saved = ModSettings::default();

    let none = resolve_mod_source(Some(OsStr::new("none")), false, &install);
    assert!(matches!(none, ModSourceMode::DisabledByEnv { .. }));
    let off = boot_with(&install, &base, none, &saved).unwrap();
    assert!(loaded(&off).is_empty());
    assert!(
        off.validated.is_none(),
        "a disabled run reads the pack directly"
    );

    let explicit = resolve_mod_source(Some(mod_a.as_os_str()), false, &install);
    assert_eq!(
        explicit,
        ModSourceMode::ExplicitPaths {
            paths: vec![mod_a.clone()]
        }
    );
    let named = boot_with(&install, &base, explicit, &saved).unwrap();
    assert_eq!(loaded(&named), ["explicit-a"]);

    // The bypass keeps what it bypasses, and loads nothing.
    let ignored_explicit = resolve_mod_source(Some(mod_a.as_os_str()), true, &install);
    assert_eq!(
        ignored_explicit,
        ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::ExplicitPaths {
                paths: vec![mod_a.clone()]
            },
        }
    );
    let ignored_dir = resolve_mod_source(None, true, &install);
    assert_eq!(
        ignored_dir,
        ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::Directory {
                mods_dir: install.mods_dir()
            },
        }
    );
    for source in [ignored_explicit, ignored_dir] {
        let bypassed = boot_with(&install, &base, source, &saved).unwrap();
        assert!(loaded(&bypassed).is_empty());
    }

    // The folder loads every mod, new ones enabled, in the saved order.
    let folder = resolve_mod_source(None, false, &install);
    assert_eq!(
        folder,
        ModSourceMode::Directory {
            mods_dir: install.mods_dir()
        }
    );
    let all = boot_with(&install, &base, folder.clone(), &saved).unwrap();
    assert_eq!(loaded(&all), ["explicit-a", "explicit-b"]);
    let ordered = entries(&[("explicit-b", true), ("explicit-a", true)]);
    let reordered = boot_with(&install, &base, folder.clone(), &ordered).unwrap();
    assert_eq!(loaded(&reordered), ["explicit-b", "explicit-a"]);
    let one_off = entries(&[("explicit-a", false)]);
    let partial = boot_with(&install, &base, folder, &one_off).unwrap();
    assert_eq!(loaded(&partial), ["explicit-b"]);
}

#[test]
fn explicit_paths_need_their_requirements_in_order() {
    let (scratch, install, base, _mods) = sandbox_with_mods("boot-explicit-deps", &[]);
    let elsewhere = scratch.join("elsewhere");
    let mod_a = install_mod(&elsewhere, "base-a", &[]);
    let mod_b = install_mod_with(
        &elsewhere,
        "dep-b",
        &json!({"requires": {"base-a": "^1"}}),
        &[],
    );
    let explicit = |paths: &[&PathBuf]| ModSourceMode::ExplicitPaths {
        paths: paths.iter().map(|p| (*p).clone()).collect(),
    };
    let saved = ModSettings::default();

    let missing = boot_with(&install, &base, explicit(&[&mod_b]), &saved)
        .expect_err("a missing requirement fails");
    assert_eq!(missing.error.mod_id, "dep-b");
    assert!(
        missing.error.detail.contains("requires `base-a`"),
        "{}",
        missing.error
    );
    assert!(
        missing.disable.is_none() && missing.suggestion.is_none(),
        "PSIV_MODS is read-only"
    );

    let reversed = boot_with(&install, &base, explicit(&[&mod_b, &mod_a]), &saved)
        .expect_err("a requirement listed after its dependent fails");
    assert!(
        reversed.error.detail.contains("load order breaks a rule"),
        "{}",
        reversed.error
    );
    assert!(reversed.suggestion.is_none(), "PSIV_MODS is read-only");

    let ordered = boot_with(&install, &base, explicit(&[&mod_a, &mod_b]), &saved).unwrap();
    assert_eq!(loaded(&ordered), ["base-a", "dep-b"]);
}

#[test]
fn a_broken_folder_order_offers_the_suggestion_and_disabling_the_mod_it_names() {
    let (_scratch, install, base, mods) = sandbox_with_mods("boot-folder-fixes", &[]);
    install_mod(&mods, "base-a", &[]);
    install_mod_with(&mods, "dep-b", &json!({"requires": {"base-a": "^1"}}), &[]);
    let folder = ModSourceMode::Directory {
        mods_dir: mods.clone(),
    };
    let saved = entries(&[("dep-b", true), ("base-a", true)]);

    let failed = boot_with(&install, &base, folder.clone(), &saved).expect_err("a broken order");
    assert!(
        failed.error.detail.contains("load order breaks a rule"),
        "{}",
        failed.error
    );
    let suggestion = failed
        .suggestion
        .clone()
        .expect("the resolver's one-click order");
    assert_eq!(suggestion, entries(&[("base-a", true), ("dep-b", true)]));
    let fixed = boot_with(&install, &base, folder.clone(), &suggestion).unwrap();
    assert_eq!(loaded(&fixed), ["base-a", "dep-b"]);

    // A missing requirement names its dependent, which can be switched off.
    fs::remove_dir_all(mods.join("base-a")).unwrap();
    let missing =
        boot_with(&install, &base, folder.clone(), &ModSettings::default()).expect_err("missing");
    assert_eq!(missing.error.mod_id, "dep-b");
    assert!(
        missing.suggestion.is_none(),
        "no order fixes a missing pack"
    );
    let (id, off) = missing.disable.expect("the mod the error names");
    assert_eq!(id.as_str(), "dep-b");
    assert_eq!(off, entries(&[("dep-b", false)]));
    let recovered = boot_with(&install, &base, folder, &off).unwrap();
    assert!(loaded(&recovered).is_empty());
}

#[test]
fn only_an_enabled_mod_of_the_folder_is_offered_for_disabling() {
    let (_scratch, install, base, mods) = sandbox_with_mods("boot-disable-target", &[]);
    install_mod(&mods, "on", &[]);
    install_mod(&mods, "off", &[]);
    let saved = entries(&[("off", false)]);
    let catalog = folder_catalog(&install, &base).unwrap();
    let plan = catalog.plan(&saved);
    assert!(disable_entries(&plan, &saved, "on").is_some());
    for blamed in ["off", "sandbox", "mods", "not a pack id", "absent"] {
        assert_eq!(disable_entries(&plan, &saved, blamed), None, "{blamed}");
    }
}

#[test]
fn skipping_mods_keeps_sandbox_saves_out_of_retail_slots() {
    use psiv_data::mods::SavePlacement;

    let (scratch, install, base, mods) = sandbox_with_mods("sandbox-saves", &[]);
    let saves = scratch.join("saves");
    let saved = ModSettings::default();
    let folder = resolve_mod_source(None, false, &install);
    let normal = boot_with(&install, &base, folder.clone(), &saved).unwrap();
    let expected = SavePlacement::of(&normal.overlay, &saves);
    assert_eq!(expected.dir, saves.join("mods/sandbox"));

    install_mod_with(&mods, "broken", &json!({"requires": {"absent": "*"}}), &[]);
    assert!(boot_with(&install, &base, folder, &saved).is_err());
    for source in [
        resolve_mod_source(None, true, &install),
        resolve_mod_source(Some(OsStr::new("none")), false, &install),
    ] {
        let run = boot_with(&install, &base, source, &saved).unwrap();
        assert!(loaded(&run).is_empty());
        assert_eq!(SavePlacement::of(&run.overlay, &saves), expected);
    }
}

#[test]
fn a_current_pack_with_a_broken_descriptor_goes_to_setup_before_using_saves() {
    let (_scratch, install, base, _) = sandbox_with_mods("broken-descriptor", &[]);
    let file = base.join("mod.json");
    for broken in [None, Some("{broken")] {
        match broken {
            None => fs::remove_file(&file).unwrap(),
            Some(contents) => fs::write(&file, contents).unwrap(),
        }
        let source = resolve_mod_source(None, false, &install);
        let run = boot_with(&install, &base, source, &ModSettings::default()).unwrap();
        let problem = StartupPack::load(&run.overlay, run.validated)
            .err()
            .expect("a root with unknown save placement must not reach the title");
        assert_eq!(problem.path(), Some(file.as_path()));
    }
}

#[test]
fn a_root_the_game_cannot_read_boots_unmodified_from_every_source() {
    let (scratch, install, sandbox, mods) = sandbox_with_mods("boot-root-states", &[]);
    let mod_a = install_mod(&mods, "a", &[]);
    // A pack an older release built has no `mod.json`.
    let stale = scratch.join("stale-pack");
    fs::create_dir_all(&stale).unwrap();
    fs::write(stale.join("manifest.json"), "{}\n").unwrap();
    let sources = [
        ModSourceMode::Directory {
            mods_dir: mods.clone(),
        },
        ModSourceMode::ExplicitPaths {
            paths: vec![mod_a.clone()],
        },
        ModSourceMode::DisabledByEnv {
            raw: "none".to_owned(),
        },
        ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::Directory {
                mods_dir: mods.clone(),
            },
        },
    ];
    for source in &sources {
        let boot = boot_with(&install, &stale, source.clone(), &ModSettings::default())
            .unwrap_or_else(|f| panic!("{source:?}: {}", f.error));
        assert!(
            boot.validated.is_none() && loaded(&boot).is_empty(),
            "{source:?}"
        );
        assert_eq!(boot.overlay.base_pack(), stale);
    }
    for source in &sources {
        let boot = boot_with(&install, &sandbox, source.clone(), &ModSettings::default())
            .unwrap_or_else(|f| panic!("{source:?}: {}", f.error));
        let loads_mods = matches!(
            source,
            ModSourceMode::Directory { .. } | ModSourceMode::ExplicitPaths { .. }
        );
        assert_eq!(boot.validated.is_some(), loads_mods, "{source:?}");
        assert_eq!(loaded(&boot), if loads_mods { vec!["a"] } else { vec![] });
    }
}

#[test]
fn a_mod_whose_descriptor_fails_is_skipped_in_the_folder_and_refused_by_path() {
    let (_scratch, install, base, mods) = sandbox_with_mods("boot-invalid-mod", &[]);
    install_mod(&mods, "good", &[]);
    let broken = mods.join("broken");
    fs::create_dir_all(&broken).unwrap();
    fs::write(broken.join("mod.json"), "{ not json").unwrap();

    let folder = ModSourceMode::Directory {
        mods_dir: mods.clone(),
    };
    let booted = boot_with(&install, &base, folder, &ModSettings::default()).unwrap();
    assert_eq!(loaded(&booted), ["good"]);
    let [skipped] = booted.skipped.as_slice() else {
        panic!("{:?}", booted.skipped);
    };
    assert_eq!(skipped.file, "mod.json");

    let named = ModSourceMode::ExplicitPaths {
        paths: vec![mods.join("good"), broken],
    };
    let refused = boot_with(&install, &base, named, &ModSettings::default())
        .expect_err("a named pack must open");
    assert_eq!(refused.error.file, "mod.json");
}

#[test]
fn a_mod_scene_that_does_not_compile_names_its_mod_and_file() {
    let (_scratch, install, base, mods) = sandbox_with_mods("boot-invalid-scene", &[]);
    install_mod(
        &mods,
        "bad-scene",
        &[(
            "scenes/bad.script",
            b"scene 0x0001\nname \"bad_npc\"\ntarget_map 0x010\nset_npc_dialogue 99 0\nend\n",
        )],
    );
    let folder = ModSourceMode::Directory { mods_dir: mods };
    let failed = boot_with(&install, &base, folder, &ModSettings::default())
        .expect_err("an invalid SetNpcDialogue NPC index fails the boot");
    assert_eq!(failed.error.mod_id, "bad-scene");
    assert_eq!(failed.error.file, "scenes/bad.script");
    assert!(failed.error.detail.contains("99"), "{}", failed.error);
    assert!(failed.disable.is_some(), "the player can switch it off");
}

#[test]
fn installed_total_conversion_root_retains_scenes_and_reports_malformed_scenes_across_bypass_modes()
{
    let (_scratch, install, tc_root, mods) = sandbox_with_mods("boot-tc-disabled-mods", &[]);
    // Turn the installed root into a total_conversion with its own scene.
    let mut manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(tc_root.join("mod.json")).unwrap()).unwrap();
    manifest["id"] = json!("installed-tc");
    manifest["kind"] = json!("total_conversion");
    fs::write(
        tc_root.join("mod.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    fs::create_dir_all(tc_root.join("scenes")).unwrap();
    fs::write(
        tc_root.join("scenes/tc_intro.script"),
        b"scene 0x0250\nname tc_intro\nset_mod_flag installed-tc:seen true\nend\n",
    )
    .unwrap();

    let bypass_modes = [
        ModSourceMode::Unconfigured,
        ModSourceMode::DisabledByEnv {
            raw: "none".to_owned(),
        },
        ModSourceMode::IgnoredForSession {
            underlying: IgnoredModSource::Directory {
                mods_dir: mods.clone(),
            },
        },
    ];

    for source in &bypass_modes {
        let booted = boot_with(&install, &tc_root, source.clone(), &ModSettings::default())
            .unwrap_or_else(|f| panic!("{source:?}: {}", f.error));
        assert!(loaded(&booted).is_empty(), "{source:?}");
        assert_eq!(
            booted.overlay.mod_scene_source(0x0250),
            Some(("installed-tc", "scenes/tc_intro.script")),
            "{source:?}"
        );
    }

    // Adding a malformed scene alongside the valid TC scene must fail boot
    // loudly across all three bypass modes rather than silently falling back
    // to unmodified() and dropping TC scenes.
    fs::write(
        tc_root.join("scenes/tc_broken.script"),
        b"not valid scene syntax\n",
    )
    .unwrap();
    for source in &bypass_modes {
        let failed = boot_with(&install, &tc_root, source.clone(), &ModSettings::default())
            .expect_err("malformed TC scene must fail boot rather than silently dropping scenes");
        assert_eq!(failed.error.mod_id, "installed-tc", "{source:?}");
        assert_eq!(
            failed.error.file, "scenes/tc_broken.script",
            "{source:?}: {}",
            failed.error
        );
    }

    // A syntactically valid scene that fails runtime compilation must also fail loudly.
    fs::write(
        tc_root.join("scenes/tc_broken.script"),
        b"scene 0x0251\nname bad_npc\ntarget_map 0x010\nset_npc_dialogue 99 0\nend\n",
    )
    .unwrap();
    for source in &bypass_modes {
        let failed = boot_with(&install, &tc_root, source.clone(), &ModSettings::default())
            .expect_err("uncompilable TC scene must fail boot across all bypass modes");
        assert_eq!(failed.error.mod_id, "installed-tc", "{source:?}");
        assert_eq!(
            failed.error.file, "scenes/tc_broken.script",
            "{source:?}: {}",
            failed.error
        );
    }

    // A standalone `base` root shipping executable `rules/*.json` must also
    // fail closed across bypass modes rather than skipping rule validation.
    let (_scratch_base, base_install, base_with_rules, _) =
        sandbox_with_mods("boot-base-rules-rejected", &[]);
    fs::write(
        base_with_rules.join("mod.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": 1,
            "id": "psiv-base",
            "name": "PSIV Base",
            "version": "1.0.0",
            "kind": "base"
        }))
        .unwrap(),
    )
    .unwrap();
    fs::create_dir_all(base_with_rules.join("rules")).unwrap();
    fs::write(
        base_with_rules.join("rules/bad.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "formulas": { "battle.physical_damage": "default_damage + 1" }
        }))
        .unwrap(),
    )
    .unwrap();
    let failed = boot_with(
        &base_install,
        &base_with_rules,
        ModSourceMode::Unconfigured,
        &ModSettings::default(),
    )
    .expect_err("standalone base root with executable rules must fail closed");
    assert!(
        failed.error.detail.contains("base root"),
        "{}",
        failed.error
    );
}
