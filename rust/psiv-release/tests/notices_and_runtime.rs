use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use psiv_release::bevy::notices::{BevyNoticesOptions, write_bevy_notices};
use psiv_release::notices::{
    self, CRATES_IO, CargoMetadata, CargoResolve, DepKind, MetadataPackage, MetadataTarget,
    NodeDep, ResolveNode, Texts,
};
use psiv_release::{DIAGNOSTIC_ENV_KEYS, diagnostic_runtime_env, flake_egl_runtime_problems};
use psiv_testkit::{repo_root, scratch_dir};

fn make_pkg(
    name: &str,
    kinds: &[&str],
    source: Option<&str>,
    manifest: &str,
    license: Option<&str>,
    repository: Option<&str>,
) -> MetadataPackage {
    MetadataPackage {
        id: name.to_owned(),
        name: name.to_owned(),
        version: "1.0.0".to_owned(),
        source: source.map(str::to_owned),
        targets: vec![MetadataTarget {
            kind: kinds.iter().map(|s| (*s).to_owned()).collect(),
        }],
        manifest_path: manifest.to_owned(),
        license: license.map(str::to_owned),
        license_file: None,
        repository: repository.map(str::to_owned),
    }
}

fn make_dep(target: &str, kinds: &[Option<&str>]) -> NodeDep {
    NodeDep {
        pkg: target.to_owned(),
        dep_kinds: kinds
            .iter()
            .map(|k| DepKind {
                kind: k.map(str::to_owned),
            })
            .collect(),
    }
}

fn make_metadata(
    packages: Vec<MetadataPackage>,
    edges: &[(&str, Vec<NodeDep>)],
    members: &[&str],
) -> CargoMetadata {
    let mut edge_map = BTreeMap::new();
    for (k, v) in edges {
        edge_map.insert(*k, v.clone());
    }
    let nodes = packages
        .iter()
        .map(|p| ResolveNode {
            id: p.id.clone(),
            deps: edge_map.get(p.id.as_str()).cloned().unwrap_or_default(),
        })
        .collect();
    CargoMetadata {
        packages,
        workspace_members: members.iter().map(|s| (*s).to_owned()).collect(),
        resolve: CargoResolve { nodes },
    }
}

fn linked_fixture() -> CargoMetadata {
    make_metadata(
        vec![
            make_pkg(
                "psiv-bevy-preview",
                &["lib"],
                None,
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "psiv-core",
                &["lib"],
                None,
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "psiv-campaign",
                &["lib"],
                None,
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "linked",
                &["lib"],
                Some(CRATES_IO),
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "deeper",
                &["lib"],
                Some(CRATES_IO),
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "from-core",
                &["lib"],
                Some(CRATES_IO),
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "test-only",
                &["lib"],
                Some(CRATES_IO),
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "build-only",
                &["lib"],
                Some(CRATES_IO),
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "campaign-only",
                &["lib"],
                Some(CRATES_IO),
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "derive",
                &["proc-macro"],
                Some(CRATES_IO),
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "macro-helper",
                &["lib"],
                Some(CRATES_IO),
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
        ],
        &[
            (
                "psiv-bevy-preview",
                vec![
                    make_dep("psiv-core", &[None]),
                    make_dep("linked", &[None]),
                    make_dep("test-only", &[Some("dev")]),
                    make_dep("derive", &[None]),
                ],
            ),
            (
                "linked",
                vec![
                    make_dep("deeper", &[None]),
                    make_dep("build-only", &[Some("build")]),
                ],
            ),
            ("psiv-core", vec![make_dep("from-core", &[None])]),
            ("psiv-campaign", vec![make_dep("campaign-only", &[None])]),
            ("derive", vec![make_dep("macro-helper", &[None])]),
        ],
        &["psiv-bevy-preview", "psiv-core", "psiv-campaign"],
    )
}

#[test]
fn normal_dependencies_through_the_workspace_are_linked() {
    let md = linked_fixture();
    let names: Vec<String> = notices::linked(&md, &["psiv-bevy-preview"])
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, vec!["deeper", "from-core", "linked"]);
}

#[test]
fn a_root_missing_from_the_workspace_fails() {
    let md = linked_fixture();
    let err = notices::linked(&md, &["psiv-bevy-preview", "psiv-pack"]).expect_err("missing root");
    assert!(err.0.contains("psiv-pack"), "{}", err.0);
}

fn make_crate_dir(base: &Path, name: &str, license: &str, files: &[&str]) -> MetadataPackage {
    let directory = base.join(name);
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("Cargo.toml"), "").unwrap();
    fs::write(directory.join("README.md"), "not a license").unwrap();
    for file in files {
        fs::write(directory.join(file), format!("{file} of {name}\n")).unwrap();
    }
    make_pkg(
        name,
        &["lib"],
        Some(CRATES_IO),
        directory.join("Cargo.toml").to_str().unwrap(),
        (!license.is_empty()).then_some(license),
        None,
    )
}

#[test]
fn a_crates_own_files_come_first() {
    let dir = scratch_dir("lic-own");
    let pkg = make_crate_dir(
        dir.path(),
        "dual",
        "MIT OR Apache-2.0",
        &["LICENSE-MIT", "LICENSE-APACHE"],
    );
    let titles: Vec<String> = notices::crate_licenses(&pkg, &notices::kept_licenses_dir())
        .unwrap()
        .into_iter()
        .map(|(t, _)| t)
        .collect();
    assert_eq!(titles, vec!["LICENSE-APACHE", "LICENSE-MIT"]);
}

#[test]
fn kit_crates_use_the_pinned_checkouts_license_only() {
    let dir = scratch_dir("lic-workspace");
    let crates = dir.path().join("crates");
    let mut pkg = make_crate_dir(&crates, "kit-pack", "MIT", &[]);
    let kept = notices::kept_licenses_dir();
    fs::write(dir.path().join("LICENSE"), "workspace terms").unwrap();

    // A registry crate with the same name must never pick up a parent's license;
    // it uses the standard kept MIT text instead.
    let registry = notices::crate_licenses(&pkg, &kept).unwrap();
    assert_eq!(registry.len(), 1);
    assert_eq!(registry[0].0, "MIT");
    assert!(!registry[0].1.contains("workspace terms"));
    pkg.source = Some("git+https://github.com/TusanHomichi/reborn-kit?rev=abc#abc".into());
    assert_eq!(
        notices::crate_licenses(&pkg, &kept).unwrap(),
        [("LICENSE".to_owned(), "workspace terms".to_owned())]
    );
    fs::write(crates.join("kit-pack/LICENSE"), "crate terms").unwrap();
    assert_eq!(
        notices::crate_licenses(&pkg, &kept).unwrap(),
        [("LICENSE".to_owned(), "crate terms".to_owned())]
    );

    // Crate nested under shell/crates finds the enclosing checkout's LICENSE.
    let shell_crates = dir.path().join("shell/crates");
    let mut shell_pkg = make_crate_dir(&shell_crates, "kit-audio", "MIT", &[]);
    shell_pkg.source = pkg.source.clone();
    assert_eq!(
        notices::crate_licenses(&shell_pkg, &kept).unwrap(),
        [("LICENSE".to_owned(), "workspace terms".to_owned())]
    );
}

#[test]
fn a_crate_with_no_file_gets_the_kept_text_for_its_license() {
    let dir = scratch_dir("lic-kept");
    let pkg = make_crate_dir(dir.path(), "mpl", "MPL-2.0", &[]);
    let lics = notices::crate_licenses(&pkg, &notices::kept_licenses_dir()).unwrap();
    assert_eq!(lics.len(), 1);
    assert_eq!(lics[0].0, "MPL-2.0");
    assert!(lics[0].1.contains("Mozilla Public License Version 2.0"));
}

#[test]
fn a_crate_with_no_file_and_no_kept_text_fails() {
    let dir = scratch_dir("lic-missing");
    let parent_traversal = ["..", "Apache-2.0"].join("/");
    let existing_sibling_traversal = ["..", "licenses", "Apache-2.0"].join("/");
    for (idx, license) in [
        "BSD-2-Clause OR BSD-3-Clause",
        "MIT AND Apache-2.0",
        "MIT AND (BSD-3-Clause OR Apache-2.0)",
        "(MIT OR Apache-2.0) AND BSD-3-Clause",
        "Apache-2.0 WITH LLVM-exception",
        "BSD-2-Clause OR Apache-2.0 WITH LLVM-exception",
        "(Apache-2.0",
        "Apache-2.0)",
        "Apache-2.0 OR ",
        parent_traversal.as_str(),
        existing_sibling_traversal.as_str(),
        "",
        "BSD-3-Clause",
    ]
    .into_iter()
    .enumerate()
    {
        let pkg = make_crate_dir(dir.path(), &format!("bare{idx}"), license, &[]);
        let err =
            notices::crate_licenses(&pkg, &notices::kept_licenses_dir()).expect_err("must fail");
        assert!(err.0.contains("ships no"), "{license}: {}", err.0);
    }
}

#[test]
fn a_crate_with_no_file_elects_a_kept_alternative_from_an_spdx_or_expression() {
    let dir = scratch_dir("lic-or-kept");
    for (idx, (license, expected, needle)) in [
        (
            "Zlib OR Apache-2.0 OR MIT",
            "Apache-2.0",
            "Version 2.0, January 2004",
        ),
        (
            "MIT OR Apache-2.0",
            "Apache-2.0",
            "Version 2.0, January 2004",
        ),
        (
            "(Zlib OR (Apache-2.0 OR MIT))",
            "Apache-2.0",
            "Version 2.0, January 2004",
        ),
        (
            "MIT AND BSD-3-Clause OR Apache-2.0",
            "Apache-2.0",
            "Version 2.0, January 2004",
        ),
        ("Apache-2.0/MIT", "Apache-2.0", "Version 2.0, January 2004"),
        ("MIT/Apache-2.0", "Apache-2.0", "Version 2.0, January 2004"),
        ("MIT", "MIT", "Permission is hereby granted"),
        ("BSL-1.0", "BSL-1.0", "Boost Software License - Version 1.0"),
    ]
    .into_iter()
    .enumerate()
    {
        let pkg = make_crate_dir(dir.path(), &format!("dual{idx}"), license, &[]);
        let lics = notices::crate_licenses(&pkg, &notices::kept_licenses_dir())
            .unwrap_or_else(|e| panic!("{license} should resolve: {e}"));
        assert_eq!(lics.len(), 1, "{license}");
        assert_eq!(lics[0].0, expected, "{license}");
        assert!(lics[0].1.contains(needle), "{license}");
    }
}

#[test]
fn identical_texts_are_written_once() {
    let mut texts = Texts::new();
    let first = texts.cite("LICENSE-MIT", "same\n");
    assert_eq!(texts.cite("LICENSE", "same"), first);
    assert_ne!(texts.cite("LICENSE-MIT", "other"), first);
    assert_eq!(texts.entries.len(), 2);
}

struct SoundCoreFixture {
    dir: psiv_testkit::TempDir,
    sysroot: PathBuf,
    bevy_metadata: CargoMetadata,
    rust_metadata: CargoMetadata,
}

fn setup_sound_core_fixture() -> SoundCoreFixture {
    let dir = scratch_dir("ntc-fix");
    let sysroot = dir.join("sysroot");
    let licenses = sysroot.join("share/doc/rust/licenses");
    fs::create_dir_all(&licenses).unwrap();
    fs::write(licenses.join("MIT.txt"), "MIT text\n").unwrap();
    fs::write(licenses.join("Apache-2.0.txt"), "Apache text\n").unwrap();
    let crate_dir = dir.join("crate");
    fs::create_dir_all(&crate_dir).unwrap();
    fs::write(crate_dir.join("LICENSE-MIT"), "crate MIT text\n").unwrap();
    let chip_dir = dir.join("chip");
    fs::create_dir(&chip_dir).unwrap();
    fs::write(chip_dir.join("LICENSE"), "opn2 MIT text\n").unwrap();
    let bevy_metadata = make_metadata(
        vec![
            make_pkg(
                "psiv-bevy-preview",
                &["lib"],
                None,
                "/x/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "serde",
                &["lib"],
                Some(CRATES_IO),
                crate_dir.join("Cargo.toml").to_str().unwrap(),
                Some("MIT"),
                Some("https://github.com/serde-rs/serde"),
            ),
            make_pkg(
                "psiv-sound",
                &["lib"],
                None,
                "/sound/Cargo.toml",
                Some("MIT"),
                None,
            ),
            make_pkg(
                "opn2",
                &["lib"],
                Some("git+https://github.com/TusanHomichi/opn2?rev=abc#abc"),
                chip_dir.join("Cargo.toml").to_str().unwrap(),
                Some("MIT"),
                Some("https://github.com/TusanHomichi/opn2"),
            ),
        ],
        &[
            (
                "psiv-bevy-preview",
                vec![make_dep("serde", &[None]), make_dep("psiv-sound", &[None])],
            ),
            ("psiv-sound", vec![make_dep("opn2", &[None])]),
        ],
        &["psiv-bevy-preview", "psiv-sound"],
    );
    let rust_metadata = make_metadata(
        vec![make_pkg(
            "psiv-pack",
            &["bin"],
            None,
            "/pack/Cargo.toml",
            Some("MIT"),
            None,
        )],
        &[],
        &["psiv-pack"],
    );
    SoundCoreFixture {
        dir,
        sysroot,
        bevy_metadata,
        rust_metadata,
    }
}

#[test]
fn the_notices_ship_no_copyleft_sound_core() {
    // The MIT synthesizer is linked through psiv-sound. Keep its actual
    // license and Git revision in the notices while excluding the old C core.
    let fix = setup_sound_core_fixture();
    let d40 = "d".repeat(40);
    let out = fix.dir.join("out");
    write_bevy_notices(
        &out,
        BevyNoticesOptions {
            metadata: Some((fix.bevy_metadata, fix.rust_metadata)),
            rust_toolchain: Some(("rustc 9.9.9".to_owned(), fix.sysroot)),
            psiv_commit: Some(&d40),
            ..BevyNoticesOptions::default()
        },
    )
    .expect("write notices");
    let names: Vec<String> = fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["THIRD-PARTY-NOTICES.txt"]);
    let text = fs::read_to_string(out.join("THIRD-PARTY-NOTICES.txt")).unwrap();
    for present in [
        "opn2 1.0.0",
        "git+https://github.com/TusanHomichi/opn2?rev=abc#abc",
        "opn2 MIT text",
        &format!("This build's complete source is PSIV commit {d40}"),
        &format!("https://github.com/TusanHomichi/PSIV/tree/{d40}"),
    ] {
        assert!(text.contains(present), "missing {present}");
    }
    for absent in [
        "Nuked",
        "ym3438",
        "nuked-opn2",
        "LESSER GENERAL PUBLIC",
        "LGPL",
    ] {
        assert!(!text.contains(absent), "the notices mention {absent}");
    }
    assert!(
        !notices::kept_licenses_dir()
            .join("LGPL-2.1-or-later.txt")
            .exists(),
        "no shipped component is under the LGPL"
    );
}

#[test]
fn a_moving_source_reference_is_refused() {
    let fix = setup_sound_core_fixture();
    let err = write_bevy_notices(
        &fix.dir.join("out"),
        BevyNoticesOptions {
            metadata: Some((fix.bevy_metadata, fix.rust_metadata)),
            rust_toolchain: Some(("rustc 9.9.9".to_owned(), fix.sysroot)),
            psiv_commit: Some("main"),
            ..BevyNoticesOptions::default()
        },
    )
    .expect_err("moving ref");
    assert!(err.0.contains("full commit hash"), "{}", err.0);
}

#[test]
fn diagnostic_runtime_env_records_only_known_graphics_keys() {
    let mut env = BTreeMap::new();
    env.insert("DISPLAY".to_owned(), ":99".to_owned());
    env.insert("LIBGL_ALWAYS_SOFTWARE".to_owned(), "1".to_owned());
    env.insert(
        "VK_DRIVER_FILES".to_owned(),
        "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json".to_owned(),
    );
    env.insert(
        "VK_ICD_FILENAMES".to_owned(),
        "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json".to_owned(),
    );
    env.insert("GH_TOKEN".to_owned(), "super-secret".to_owned());
    env.insert("HOME".to_owned(), "/home/dev".to_owned());

    let snapshot = diagnostic_runtime_env(&env);
    let obj = snapshot.as_object().expect("JSON object");
    assert_eq!(obj.len(), DIAGNOSTIC_ENV_KEYS.len());
    for key in DIAGNOSTIC_ENV_KEYS {
        assert!(obj.contains_key(key), "missing key {key}");
    }
    assert_eq!(obj["DISPLAY"], ":99");
    assert_eq!(obj["LIBGL_ALWAYS_SOFTWARE"], "1");
    assert_eq!(
        obj["VK_DRIVER_FILES"],
        "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json"
    );
    assert_eq!(
        obj["VK_ICD_FILENAMES"],
        "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json"
    );
    assert!(obj["LD_LIBRARY_PATH"].is_null());
    assert!(obj["NIX_LD"].is_null());
    assert!(!obj.contains_key("GH_TOKEN"));
    assert!(!obj.contains_key("HOME"));
}

#[test]
fn publish_step_combines_generated_notes_with_quick_start() {
    let workflow = fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    let idx = workflow
        .find("- name: Publish the release")
        .expect("missing Publish the release step");
    let step = &workflow[idx..];
    assert!(
        step.contains("releases/generate-notes") || step.contains("--generate-notes"),
        "Publish the release step must include generated per-release changes"
    );
    assert!(step.contains("docs/PLAYING.md"));
    assert!(step.contains("docs/MODDING.md"));
    assert!(step.contains("Launch \\`psiv\\`, \\`PSIV.exe\\`, or \\`PSIV.app\\`"));
}

#[test]
fn flake_sets_egl_vendor_dir_emits_runtime_env_and_checks_egl() {
    let flake = fs::read_to_string(repo_root().join("flake.nix")).unwrap();
    assert_eq!(flake_egl_runtime_problems(&flake), Vec::<String>::new());
    let broken = flake.replace("--set __EGL_VENDOR_LIBRARY_DIRS", "# omitted");
    assert!(!flake_egl_runtime_problems(&broken).is_empty());
}
