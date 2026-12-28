//! Round 2 regression tests for Phase 3 & Phase 4 hardening:
//! - Single-pass `BoundedPackSource` discovery (including symlinked pack dirs
//!   with oversized manifests and faithful incomplete-scan tracking)
//! - Raw manifest byte equality (catching BOM-only TOCTOU mutations)
//! - Strict WGSL interface checks (`Rectangle` Mesh2d locations 0..=2 and
//!   single-token literal attribute rejection of compound expressions).

use super::*;

#[test]
fn single_pass_bounded_discovery_catches_symlinked_oversized_pack_and_keeps_incomplete_scan() {
    let (_scratch, base, mods) = synthetic("round2-bounded-discovery");

    // 1. Valid sibling mod in mods/.
    let _valid = init_mod(&mods, "valid-mod", &json!({}));

    // 2. Oversized mod.json (> 1 MiB) inside a symlinked pack directory under mods/.
    #[cfg(unix)]
    {
        let external_huge = _scratch.join("external-huge-pack");
        fs::create_dir_all(&external_huge).unwrap();
        fs::write(
            external_huge.join("mod.json"),
            vec![b' '; MAX_MANIFEST_BYTES + 64],
        )
        .unwrap();
        std::os::unix::fs::symlink(&external_huge, mods.join("symlinked-huge")).unwrap();

        // 3. Broken symlink entry in mods/ (unreadable) alongside valid + oversized packs.
        std::os::unix::fs::symlink(_scratch.join("missing-target"), mods.join("broken-link"))
            .unwrap();

        let catalog = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
        assert!(
            catalog
                .mods()
                .any(|m| m.pack.manifest.id.as_str() == "valid-mod"),
            "valid sibling mod must still be discovered"
        );
        assert!(
            catalog
                .unreadable()
                .iter()
                .any(|u| u.source.ends_with("symlinked-huge")
                    && u.error.to_string().contains("exceeds maximum allowed size")),
            "symlinked pack dir with oversized mod.json must be rejected via BoundedPackSource: {:?}",
            catalog.unreadable()
        );
        assert!(
            catalog.migration_scan().gap().is_some(),
            "unreadable entry in folder alongside oversized pack must keep scan marked incomplete"
        );
    }
}

#[test]
fn bom_only_manifest_mutation_between_scan_and_mount_fails_closed() {
    let (_scratch, base, mods) = synthetic("round2-bom-toctou");
    let target = mods.join("bom-toctou");
    init_mod_dir(
        &target,
        &json!({
            "schema_version": 1,
            "id": "bom-toctou",
            "name": "BOM TOCTOU",
            "version": "1.0.0",
            "kind": "overlay"
        }),
    )
    .unwrap();
    let manifest_path = target.join("mod.json");
    let original_bytes = fs::read(&manifest_path).unwrap();

    let catalog = ModCatalog::scan(&base, &Selection::Paths(vec![target])).unwrap();
    let plan = catalog.plan(&ModSettings::default());

    // Prepend UTF-8 BOM only (identical decoded JSON & SourceMap text, different raw bytes!).
    let mut with_bom = vec![0xEF, 0xBB, 0xBF];
    with_bom.extend_from_slice(&original_bytes);
    fs::write(&manifest_path, &with_bom).unwrap();

    let err = catalog
        .load_validated(&plan)
        .expect_err("BOM-only mutation between discovery and mount must fail closed");
    assert!(
        err.to_string()
            .contains("changed on disk between discovery and mount"),
        "{err}"
    );
}

#[test]
fn wgsl_interface_rejects_compound_attr_expressions_and_non_rectangle_mesh2d_locations() {
    // Compound expressions in @group / @binding / @location MUST be rejected.
    let compound_group = r#"
struct U { v: vec4<f32> }
@group(2 + 1) @binding(0) var<uniform> u: U;
@fragment
fn fs_main() -> @location(0) vec4<f32> { return u.v; }
"#;
    assert!(
        validate_psiv_wgsl_interface(SLOT_POST_CRT, compound_group).is_err(),
        "@group(2 + 1) must be rejected"
    );

    let compound_both = r#"
struct U { v: vec4<f32> }
@group(1 + 1) @binding(0 + 0) var<uniform> u: U;
@fragment
fn fs_main() -> @location(0) vec4<f32> { return u.v; }
"#;
    assert!(
        validate_psiv_wgsl_interface(SLOT_POST_CRT, compound_both).is_err(),
        "@group(1 + 1) @binding(0 + 0) must be rejected"
    );

    // Rectangle Mesh2d only provides @location(0..=2); @location(3) and @location(4) must fail.
    for loc in [3u32, 4u32] {
        let wgsl = format!(
            "@fragment fn fs_main(@location({loc}) extra: vec4<f32>) -> @location(0) vec4<f32> {{ return extra; }}"
        );
        assert!(
            validate_psiv_wgsl_interface(SLOT_POST_CRT, &wgsl).is_err(),
            "@location({loc}) must be rejected for Rectangle Mesh2d"
        );
    }

    // Valid Rectangle Mesh2d inputs (@location(0..=2), @builtin(position), @builtin(front_facing)) succeed.
    let valid_inputs = r#"
@fragment
fn fs_main(
    @builtin(position) pos: vec4<f32>,
    @builtin(front_facing) ff: bool,
    @location(0) world_pos: vec4<f32>,
    @location(1) world_norm: vec3<f32>,
    @location(2) @interpolate(perspective, center) uv: vec2<f32>,
) -> @location(0) vec4<f32> {
    let _p = pos;
    let _f = ff;
    let _w = world_pos;
    let _n = world_norm;
    return vec4<f32>(uv, 0.0, 1.0);
}
"#;
    assert!(validate_psiv_wgsl_interface(SLOT_POST_CRT, valid_inputs).is_ok());

    // Wrong input type, non-perspective/center interpolation, and duplicate @fragment are rejected.
    for (label, wgsl) in [
        (
            "wrong uv type",
            "@fragment fn fs_main(@location(2) uv: vec4<f32>) -> @location(0) vec4<f32> { return uv; }",
        ),
        (
            "linear interpolation",
            "@fragment fn fs_main(@location(2) @interpolate(linear) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(uv, 0.0, 1.0); }",
        ),
        (
            "centroid sampling",
            "@fragment fn fs_main(@location(2) @interpolate(perspective, centroid) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(uv, 0.0, 1.0); }",
        ),
        (
            "duplicate fragment",
            "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }\n@fragment fn fs_other() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
    ] {
        assert!(
            validate_psiv_wgsl_interface(SLOT_POST_CRT, wgsl).is_err(),
            "portable WGSL interface check must reject `{label}`"
        );
    }
}

#[test]
fn standalone_root_only_fast_path_rejects_manifest_mutation_between_scan_and_mount() {
    let (_scratch, base, _mods) = synthetic("round3-root-toctou");
    let catalog = ModCatalog::scan(&base, &Selection::Paths(Vec::new())).unwrap();
    let plan = catalog.plan(&ModSettings::default());

    let manifest_path = base.join("mod.json");
    let mut mutated = fs::read(&manifest_path).unwrap();
    mutated.push(b'\n');
    fs::write(&manifest_path, &mutated).unwrap();

    let err = catalog
        .load_validated(&plan)
        .expect_err("standalone root-only fast path must reject mutated mod.json");
    assert!(
        err.to_string()
            .contains("changed on disk between discovery and mount"),
        "{err}"
    );
}
