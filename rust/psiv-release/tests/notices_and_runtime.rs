use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use psiv_release::linux_runtime::{self, LinuxRuntimeOptions, RUNTIME_ENV_VAR};
use psiv_release::notices::{
    self, CRATES_IO, CargoMetadata, CargoResolve, CopyrightComponent, CopyrightPart, DepKind,
    GodotRecords, GodotVersionInfo, MetadataPackage, MetadataTarget, NodeDep, NoticeError,
    ResolveNode, Texts, WriteNoticesOptions,
};
use psiv_release::{LINUX, WINDOWS, flake_egl_runtime_problems, smoke};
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
                "psiv-godot",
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
                "psiv-godot",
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
        &["psiv-godot", "psiv-core", "psiv-campaign"],
    )
}

#[test]
fn normal_dependencies_through_the_workspace_are_linked() {
    let md = linked_fixture();
    let names: Vec<String> = notices::linked(&md, &["psiv-godot"])
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, vec!["deeper", "from-core", "linked"]);
}

#[test]
fn a_root_missing_from_the_workspace_fails() {
    let md = linked_fixture();
    let err = notices::linked(&md, &["psiv-godot", "psiv-pack"]).expect_err("missing root");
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

struct NoticesFixture {
    dir: psiv_testkit::TempDir,
    sysroot: PathBuf,
    godot_json: PathBuf,
    metadata: CargoMetadata,
}

fn setup_notices_fixture() -> NoticesFixture {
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
    let metadata = make_metadata(
        vec![
            make_pkg(
                "psiv-godot",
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
                "psiv-godot",
                vec![make_dep("serde", &[None]), make_dep("psiv-sound", &[None])],
            ),
            ("psiv-sound", vec![make_dep("opn2", &[None])]),
        ],
        &["psiv-godot", "psiv-sound"],
    );
    let records = GodotRecords {
        version: Some(GodotVersionInfo {
            major: Some(serde_json::json!(4)),
            minor: Some(serde_json::json!(7)),
            patch: Some(serde_json::json!(1)),
            status: Some("stable".to_owned()),
            string: Some("4.7.1-stable (official)".to_owned()),
        }),
        license: "Copyright (c) Godot Engine contributors.\nPermission is hereby granted"
            .to_owned(),
        copyright: vec![CopyrightComponent {
            name: "Godot Engine".to_owned(),
            parts: vec![CopyrightPart {
                files: vec!["*".to_owned()],
                copyright: vec!["2014-present, Godot Engine contributors".to_owned()],
                license: "Expat".to_owned(),
            }],
        }],
        licenses: [("Expat".to_owned(), "Expat text".to_owned())]
            .into_iter()
            .collect(),
    };
    let godot_val = serde_json::json!({
        "version": {
            "major": records.version.as_ref().unwrap().major,
            "minor": records.version.as_ref().unwrap().minor,
            "patch": records.version.as_ref().unwrap().patch,
            "status": records.version.as_ref().unwrap().status,
            "string": records.version.as_ref().unwrap().string,
        },
        "license": records.license,
        "copyright": records.copyright.iter().map(|c| serde_json::json!({
            "name": c.name,
            "parts": c.parts.iter().map(|p| serde_json::json!({
                "files": p.files, "copyright": p.copyright, "license": p.license,
            })).collect::<Vec<_>>()
        })).collect::<Vec<_>>(),
        "licenses": records.licenses,
    });
    let godot_json = dir.join("godot.json");
    fs::write(&godot_json, serde_json::to_string(&godot_val).unwrap()).unwrap();
    NoticesFixture {
        dir,
        sysroot,
        godot_json,
        metadata,
    }
}

fn write_with_fix(
    fix: &NoticesFixture,
    pinned: &str,
    psiv_commit: &str,
) -> Result<Vec<PathBuf>, NoticeError> {
    notices::write_notices(
        &fix.godot_json,
        &fix.dir.join("out"),
        WriteNoticesOptions {
            targets: &[],
            roots: &["psiv-godot"],
            pinned,
            metadata: Some(fix.metadata.clone()),
            rust_toolchain: Some(("rustc 9.9.9".to_owned(), fix.sysroot.clone())),
            psiv_commit: Some(psiv_commit),
            ..WriteNoticesOptions::default()
        },
    )
}

#[test]
fn every_file_is_written_and_names_its_parts() {
    let fix = setup_notices_fixture();
    let d40 = "d".repeat(40);
    let written = write_with_fix(&fix, "4.7.1", &d40).expect("write notices");
    let out = fix.dir.join("out");
    assert_eq!(written, vec![out.join("THIRD-PARTY-NOTICES.txt")]);
    let text = fs::read_to_string(&written[0]).unwrap();
    for part in [
        "Godot Engine 4.7.1-stable (official)",
        "Expat text",
        "serde 1.0.0",
        "https://crates.io/crates/serde/1.0.0",
        "crate MIT text",
        "rustc 9.9.9",
        &format!("This build's complete source is PSIV commit {d40}"),
        &format!("https://github.com/TusanHomichi/PSIV/tree/{d40}"),
    ] {
        assert!(text.contains(part), "missing {part}");
    }
}

#[test]
fn the_notices_ship_no_copyleft_sound_core() {
    // The MIT synthesizer is linked through psiv-sound. Keep its actual
    // license and Git revision in the notices while excluding the old C core.
    let fix = setup_notices_fixture();
    write_with_fix(&fix, "4.7.1", &"d".repeat(40)).expect("write notices");
    let out = fix.dir.join("out");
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
fn another_godots_records_are_refused() {
    let fix = setup_notices_fixture();
    let err = write_with_fix(&fix, "4.7.2", &"d".repeat(40)).expect_err("wrong version");
    assert!(err.0.contains("not the pinned 4.7.2-stable"), "{}", err.0);
}

#[test]
fn a_moving_source_reference_is_refused() {
    let fix = setup_notices_fixture();
    let err = write_with_fix(&fix, "4.7.1", "main").expect_err("moving ref");
    assert!(err.0.contains("full commit hash"), "{}", err.0);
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
}

struct MesaFixture {
    _dir: psiv_testkit::TempDir,
    mesa: PathBuf,
    dri_dir: PathBuf,
    egl_vendor_dir: PathBuf,
    ld_so: PathBuf,
    spec: PathBuf,
    empty_sys_egl: Vec<PathBuf>,
}

fn setup_mesa() -> MesaFixture {
    let dir = scratch_dir("mesa-env");
    let mesa = dir.join("mesa");
    let dri_dir = mesa.join("lib").join("dri");
    fs::create_dir_all(&dri_dir).unwrap();
    fs::write(dri_dir.join("libdril_dri.so"), b"").unwrap();
    let egl_vendor_dir = mesa.join("share").join("glvnd").join("egl_vendor.d");
    fs::create_dir_all(&egl_vendor_dir).unwrap();
    fs::write(egl_vendor_dir.join("50_mesa.json"), "{}\n").unwrap();
    let ld_so = dir.join("glibc/lib/ld-linux-x86-64.so.2");
    fs::create_dir_all(ld_so.parent().unwrap()).unwrap();
    fs::write(&ld_so, b"\x7fELF").unwrap();
    let spec = dir.join("godot-runtime-env.json");
    let spec_json = serde_json::json!({
        "LD_LIBRARY_PATH": format!("{}:/nix/store/x11/lib", mesa.join("lib").display()),
        "LIBGL_DRIVERS_PATH": dri_dir.to_string_lossy(),
        "__GLX_VENDOR_LIBRARY_NAME": "mesa",
        "__EGL_VENDOR_LIBRARY_DIRS": egl_vendor_dir.to_string_lossy(),
        "NIX_LD": ld_so.to_string_lossy(),
    });
    fs::write(&spec, serde_json::to_string(&spec_json).unwrap()).unwrap();
    let empty_sys_egl = vec![dir.join("no-egl-vendor.d")];
    MesaFixture {
        _dir: dir,
        mesa,
        dri_dir,
        egl_vendor_dir,
        ld_so,
        spec,
        empty_sys_egl,
    }
}

#[test]
fn runtime_env_json_prepends_mesa_sets_egl_and_aligns_nix_ld() {
    let fx = setup_mesa();
    let mut base = BTreeMap::new();
    base.insert("LD_LIBRARY_PATH".to_owned(), "/custom/lib".to_owned());
    base.insert(
        "NIX_LD".to_owned(),
        "/run/current-system/sw/share/nix-ld/lib/ld.so".to_owned(),
    );
    let mut source = base.clone();
    source.insert(
        RUNTIME_ENV_VAR.to_owned(),
        fx.spec.to_string_lossy().into_owned(),
    );
    let out = linux_runtime::apply_linux_runtime_env(
        &base,
        &LinuxRuntimeOptions {
            source_env: Some(source),
            system_egl_dirs: Some(fx.empty_sys_egl),
            runtime_env_file: None,
            is_linux: Some(true),
        },
    );
    assert_eq!(
        out.get("LD_LIBRARY_PATH").map(String::as_str),
        Some(
            format!(
                "{}:/nix/store/x11/lib:/custom/lib",
                fx.mesa.join("lib").display()
            )
            .as_str()
        )
    );
    assert_eq!(
        out.get("LIBGL_DRIVERS_PATH").map(String::as_str),
        Some(fx.dri_dir.to_string_lossy().as_ref())
    );
    assert_eq!(
        out.get("__GLX_VENDOR_LIBRARY_NAME").map(String::as_str),
        Some("mesa")
    );
    assert_eq!(
        out.get("__EGL_VENDOR_LIBRARY_DIRS").map(String::as_str),
        Some(fx.egl_vendor_dir.to_string_lossy().as_ref())
    );
    assert_eq!(
        out.get("NIX_LD").map(String::as_str),
        Some(fx.ld_so.to_string_lossy().as_ref())
    );
    assert!(!out.contains_key(RUNTIME_ENV_VAR));
}

#[test]
fn standard_fhs_linux_without_nix_runtime_env_is_unchanged() {
    let dir = scratch_dir("fhs-env");
    let sys_egl = dir.join("usr/share/glvnd/egl_vendor.d");
    fs::create_dir_all(&sys_egl).unwrap();
    fs::write(sys_egl.join("50_mesa.json"), "{}\n").unwrap();
    let mut base = BTreeMap::new();
    base.insert("PATH".to_owned(), "/usr/bin".to_owned());
    let out = linux_runtime::apply_linux_runtime_env(
        &base,
        &LinuxRuntimeOptions {
            source_env: Some(base.clone()),
            system_egl_dirs: Some(vec![sys_egl]),
            runtime_env_file: Some(dir.join("missing.json")),
            is_linux: Some(true),
        },
    );
    assert_eq!(out, base);
    assert!(!out.contains_key("NIX_LD"));
}

#[test]
fn derives_mesa_egl_vendor_dir_from_manual_glx_env_when_system_lacks_glvnd() {
    let fx = setup_mesa();
    let mut base = BTreeMap::new();
    base.insert(
        "LD_LIBRARY_PATH".to_owned(),
        fx.mesa.join("lib").to_string_lossy().into_owned(),
    );
    base.insert(
        "LIBGL_DRIVERS_PATH".to_owned(),
        fx.dri_dir.to_string_lossy().into_owned(),
    );
    base.insert("__GLX_VENDOR_LIBRARY_NAME".to_owned(), "mesa".to_owned());
    assert!(!base.contains_key("__EGL_VENDOR_LIBRARY_DIRS"));
    let out = linux_runtime::apply_linux_runtime_env(
        &base,
        &LinuxRuntimeOptions {
            source_env: Some(base.clone()),
            system_egl_dirs: Some(fx.empty_sys_egl),
            runtime_env_file: Some(fx.mesa.join("missing.json")),
            is_linux: Some(true),
        },
    );
    assert_eq!(
        out.get("__EGL_VENDOR_LIBRARY_DIRS").map(String::as_str),
        Some(fx.egl_vendor_dir.to_string_lossy().as_ref())
    );
}

#[test]
fn negative_control_missing_egl_json_is_not_fabricated_and_non_linux_is_noop() {
    let fx = setup_mesa();
    fs::remove_file(fx.egl_vendor_dir.join("50_mesa.json")).unwrap();
    let mut base = BTreeMap::new();
    base.insert(
        "LIBGL_DRIVERS_PATH".to_owned(),
        fx.dri_dir.to_string_lossy().into_owned(),
    );
    let out = linux_runtime::apply_linux_runtime_env(
        &base,
        &LinuxRuntimeOptions {
            source_env: Some(base.clone()),
            system_egl_dirs: Some(fx.empty_sys_egl.clone()),
            runtime_env_file: Some(fx.mesa.join("missing.json")),
            is_linux: Some(true),
        },
    );
    assert!(!out.contains_key("__EGL_VENDOR_LIBRARY_DIRS"));

    let mut path_env = BTreeMap::new();
    path_env.insert("PATH".to_owned(), "/bin".to_owned());
    let mut spec_src = BTreeMap::new();
    spec_src.insert(
        RUNTIME_ENV_VAR.to_owned(),
        fx.spec.to_string_lossy().into_owned(),
    );
    let non_linux = linux_runtime::apply_linux_runtime_env(
        &path_env,
        &LinuxRuntimeOptions {
            source_env: Some(spec_src),
            system_egl_dirs: Some(fx.empty_sys_egl),
            runtime_env_file: None,
            is_linux: Some(false),
        },
    );
    assert_eq!(non_linux, path_env);
}

#[test]
fn first_run_environment_applies_runtime_env_on_linux_only_and_strips_psiv_var() {
    let fx = setup_mesa();
    let dir = scratch_dir("first-env");
    let mut src = BTreeMap::new();
    src.insert(
        RUNTIME_ENV_VAR.to_owned(),
        fx.spec.to_string_lossy().into_owned(),
    );
    let linux_env = smoke::first_run_environment(
        &dir.join("home"),
        &dir.join("saves"),
        Some(&LINUX),
        &src,
        Some(true),
    );
    let win_env = smoke::first_run_environment(
        &dir.join("home"),
        &dir.join("saves"),
        Some(&WINDOWS),
        &src,
        Some(true),
    );
    assert_eq!(
        linux_env
            .get("__EGL_VENDOR_LIBRARY_DIRS")
            .map(String::as_str),
        Some(fx.egl_vendor_dir.to_string_lossy().as_ref())
    );
    assert!(!linux_env.contains_key(RUNTIME_ENV_VAR));
    assert!(!win_env.contains_key("__EGL_VENDOR_LIBRARY_DIRS"));
}

#[test]
fn flake_sets_egl_vendor_dir_emits_runtime_env_and_checks_egl() {
    let flake = fs::read_to_string(repo_root().join("flake.nix")).unwrap();
    assert_eq!(flake_egl_runtime_problems(&flake), Vec::<String>::new());
    let broken = flake.replace("--set __EGL_VENDOR_LIBRARY_DIRS", "# omitted");
    assert!(!flake_egl_runtime_problems(&broken).is_empty());
}
