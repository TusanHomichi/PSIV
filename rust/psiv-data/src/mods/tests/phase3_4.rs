//! Phase 3 (`BoundedPackSource` + `kit-wasm` staging) and Phase 4 (`kit-ui`
//! presentation-only themes, audio cues, and WGSL shaders) tests.

use super::*;
use kit_pack::PackSource as _;
use kit_pack::saves::SaveScope;
use kit_pack::source::RelPath;

fn push_uleb(out: &mut Vec<u8>, mut val: usize) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

fn push_section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    push_uleb(out, body.len());
    out.extend_from_slice(body);
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    push_uleb(out, s.len());
    out.extend_from_slice(s.as_bytes());
}

/// Builds a tiny valid `.wasm` module exporting `export_name: (i32, i32, i32, i32) -> i32`
/// returning `param3 + delta`.
fn wasm_add_delta(export_name: &str, delta: i32) -> Vec<u8> {
    let mut out = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    // Type section: 1 func type (i32, i32, i32, i32) -> i32
    push_section(&mut out, 1, &[1, 0x60, 4, 0x7F, 0x7F, 0x7F, 0x7F, 1, 0x7F]);
    // Function section: 1 func of type 0
    push_section(&mut out, 3, &[1, 0]);
    // Export section
    let mut exp = vec![1];
    push_str(&mut exp, export_name);
    exp.extend_from_slice(&[0x00, 0]);
    push_section(&mut out, 7, &exp);
    // Code section: local.get 3, i32.const delta, i32.add, end
    let mut body = vec![0, 0x20, 0x03, 0x41];
    // signed LEB128 for small positive delta (0..63)
    body.push((delta & 0x3F) as u8);
    body.extend_from_slice(&[0x6A, 0x0B]);
    let mut code = vec![1];
    push_uleb(&mut code, body.len());
    code.extend_from_slice(&body);
    push_section(&mut out, 10, &code);
    out
}

/// Builds a `.wasm` module exporting `calc: (i32, i32) -> i32` (wrong ABI).
fn wasm_wrong_abi() -> Vec<u8> {
    let mut out = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut out, 1, &[1, 0x60, 2, 0x7F, 0x7F, 1, 0x7F]);
    push_section(&mut out, 3, &[1, 0]);
    let mut exp = vec![1];
    push_str(&mut exp, "calc");
    exp.extend_from_slice(&[0x00, 0]);
    push_section(&mut out, 7, &exp);
    let body = [0u8, 0x20, 0x00, 0x0B];
    let mut code = vec![1];
    push_uleb(&mut code, body.len());
    code.extend_from_slice(&body);
    push_section(&mut out, 10, &code);
    out
}

/// Builds a `.wasm` module exporting a global (not a function) named `calc`.
fn wasm_non_func_export() -> Vec<u8> {
    let mut out = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    // Global section: 1 immutable i32 = 7
    push_section(&mut out, 6, &[1, 0x7F, 0x00, 0x41, 7, 0x0B]);
    // Export section: kind 0x03 (Global), index 0
    let mut exp = vec![1];
    push_str(&mut exp, "calc");
    exp.extend_from_slice(&[0x03, 0]);
    push_section(&mut out, 7, &exp);
    out
}

fn write_wasm_overlay(dir: &Path, id: &str, caps: &[&str], extra: serde_json::Value) {
    let mut manifest = json!({
        "schema_version": 1,
        "id": id,
        "name": id,
        "version": "1.0.0",
        "kind": "overlay",
        "capabilities": caps,
    });
    if let (Some(dst), Some(src)) = (manifest.as_object_mut(), extra.as_object()) {
        dst.extend(src.clone());
    }
    init_mod_dir(dir, &manifest).unwrap();
}

#[test]
fn bounded_pack_source_enforces_caps_and_preserves_bom_manifests() {
    let scratch = scratch_dir("bounded-source");
    let root = scratch.path();
    // BOM-intact valid manifest under 1 MiB succeeds.
    let mut bom_manifest = vec![0xEF, 0xBB, 0xBF];
    bom_manifest.extend_from_slice(
        br#"{"schema_version":1,"id":"bom-pack","name":"BOM","version":"1.0.0","kind":"overlay"}"#,
    );
    fs::write(root.join("mod.json"), &bom_manifest).unwrap();
    let src = BoundedPackSource::new(root);
    let read = src.read(&RelPath::parse("mod.json").unwrap()).unwrap();
    assert_eq!(read, bom_manifest);

    // Oversized .wgsl (> 64 KiB) is refused cleanly.
    fs::create_dir_all(root.join("shaders")).unwrap();
    fs::write(
        root.join("shaders/huge.wgsl"),
        vec![b' '; MAX_WGSL_BYTES + 1],
    )
    .unwrap();
    let err = src
        .read(&RelPath::parse("shaders/huge.wgsl").unwrap())
        .unwrap_err();
    assert!(
        err.to_string().contains("exceeds maximum allowed size"),
        "{err}"
    );

    // Oversized mod.json (> 1 MiB) is refused cleanly.
    fs::write(root.join("mod.json"), vec![b' '; MAX_MANIFEST_BYTES + 1]).unwrap();
    let err = src.read(&RelPath::parse("mod.json").unwrap()).unwrap_err();
    assert!(
        err.to_string().contains("exceeds maximum allowed size"),
        "{err}"
    );
}

#[test]
fn wasm_provider_staging_validates_capabilities_abi_ownership_conflicts_and_saves() {
    let (_scratch, base, mods) = synthetic("wasm-staging");
    let wasm_good = wasm_add_delta("calc_dmg", 15);

    // 1. Valid WASM provider compiles, retains CompiledModule, and isolates saves.
    let ok_mod = mods.join("wasm-ok");
    write_wasm_overlay(
        &ok_mod,
        "wasm-ok",
        &[CAP_SIM_BATTLE, CAP_WASM_BATTLE],
        json!({}),
    );
    fs::create_dir_all(ok_mod.join("assets/wasm")).unwrap();
    fs::write(ok_mod.join("assets/wasm/damage.wasm"), &wasm_good).unwrap();
    write_json(
        &ok_mod,
        "patches/rules/wasm.json",
        &json!({
            "wasm_providers": {
                "battle.damage": {
                    "module": "wasm/damage.wasm",
                    "export": "calc_dmg",
                    "call_fuel": 25000
                }
            }
        }),
    );
    let (overlay, _) = load_paths(&base, std::slice::from_ref(&ok_mod)).unwrap();
    assert_eq!(overlay.compiled_rules().wasm_providers.len(), 1);
    assert_eq!(
        overlay.compiled_rules().wasm_providers[0].slot,
        PROVIDER_BATTLE_DAMAGE
    );
    assert_eq!(overlay.compiled_rules().wasm_providers[0].call_fuel, 25_000);
    assert!(
        matches!(overlay.save_plan().scope, SaveScope::Profile { .. }),
        "WASM mods must always isolate saves"
    );

    // 2. Missing CAP_WASM_BATTLE is rejected.
    let no_cap = mods.join("no-wasm-cap");
    write_wasm_overlay(&no_cap, "no-wasm-cap", &[CAP_SIM_BATTLE], json!({}));
    fs::create_dir_all(no_cap.join("assets/wasm")).unwrap();
    fs::write(no_cap.join("assets/wasm/damage.wasm"), &wasm_good).unwrap();
    write_json(
        &no_cap,
        "patches/rules/wasm.json",
        &json!({
            "wasm_providers": {
                "battle.damage": { "module": "wasm/damage.wasm", "export": "calc_dmg" }
            }
        }),
    );
    let err = load_paths(&base, &[no_cap]).unwrap_err().to_string();
    assert!(err.contains(CAP_WASM_BATTLE), "{err}");

    // 3. Cross-pack `.wasm` owner-asset hijacking is rejected.
    let hijacker = mods.join("hijacker");
    write_wasm_overlay(
        &hijacker,
        "hijacker",
        &[CAP_SIM_BATTLE, CAP_WASM_BATTLE],
        json!({ "load_after": ["wasm-ok"] }),
    );
    fs::create_dir_all(hijacker.join("assets/wasm")).unwrap();
    fs::write(
        hijacker.join("assets/wasm/damage.wasm"),
        wasm_add_delta("calc_dmg", 99),
    )
    .unwrap();
    let err = load_paths(&base, &[ok_mod.clone(), hijacker])
        .unwrap_err()
        .to_string();
    assert!(err.contains("cross-pack WASM asset binding"), "{err}");

    // 4. Unordered conflict on wasm_providers.battle.damage is rejected.
    let rival = mods.join("wasm-rival");
    write_wasm_overlay(
        &rival,
        "wasm-rival",
        &[CAP_SIM_BATTLE, CAP_WASM_BATTLE],
        json!({}),
    );
    fs::create_dir_all(rival.join("assets/wasm")).unwrap();
    fs::write(
        rival.join("assets/wasm/rival.wasm"),
        wasm_add_delta("calc_dmg", 20),
    )
    .unwrap();
    write_json(
        &rival,
        "patches/rules/rival.json",
        &json!({
            "wasm_providers": {
                "battle.damage": { "module": "wasm/rival.wasm", "export": "calc_dmg" }
            }
        }),
    );
    let err = load_paths(&base, &[ok_mod.clone(), rival.clone()])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("both define") && err.contains("load_after"),
        "{err}"
    );

    // 5. Ordered override via load_after succeeds cleanly.
    write_wasm_overlay(
        &rival,
        "wasm-rival",
        &[CAP_SIM_BATTLE, CAP_WASM_BATTLE],
        json!({ "load_after": ["wasm-ok"] }),
    );
    let (ordered, _) = load_paths(&base, &[ok_mod.clone(), rival]).unwrap();
    assert_eq!(ordered.compiled_rules().wasm_providers.len(), 1);
    assert_eq!(
        ordered.compiled_rules().wasm_providers[0].pack.as_str(),
        "wasm-rival"
    );

    // 6. Split-field ownership (including `$unset` / `null` on `call_fuel`) is rejected.
    let patch_fuel = mods.join("patch-fuel");
    write_wasm_overlay(
        &patch_fuel,
        "patch-fuel",
        &[CAP_SIM_BATTLE, CAP_WASM_BATTLE],
        json!({ "load_after": ["wasm-ok"] }),
    );
    write_json(
        &patch_fuel,
        "patches/rules/wasm.json",
        &json!({
            "wasm_providers": {
                "battle.damage": { "call_fuel": null }
            }
        }),
    );
    let err = load_paths(&base, &[ok_mod.clone(), patch_fuel])
        .unwrap_err()
        .to_string();
    assert!(err.contains("split ownership"), "{err}");

    // 7. Wrong export ABI and non-function export are rejected at staging time.
    let bad_abi = mods.join("bad-abi");
    write_wasm_overlay(
        &bad_abi,
        "bad-abi",
        &[CAP_SIM_BATTLE, CAP_WASM_BATTLE],
        json!({}),
    );
    fs::create_dir_all(bad_abi.join("assets/wasm")).unwrap();
    fs::write(bad_abi.join("assets/wasm/wrong.wasm"), wasm_wrong_abi()).unwrap();
    write_json(
        &bad_abi,
        "patches/rules/wasm.json",
        &json!({
            "wasm_providers": {
                "battle.damage": { "module": "wasm/wrong.wasm", "export": "calc" }
            }
        }),
    );
    let err = load_paths(&base, &[bad_abi]).unwrap_err().to_string();
    assert!(err.contains("ABI error"), "{err}");

    let non_func = mods.join("non-func");
    write_wasm_overlay(
        &non_func,
        "non-func",
        &[CAP_SIM_BATTLE, CAP_WASM_BATTLE],
        json!({}),
    );
    fs::create_dir_all(non_func.join("assets/wasm")).unwrap();
    fs::write(
        non_func.join("assets/wasm/global.wasm"),
        wasm_non_func_export(),
    )
    .unwrap();
    write_json(
        &non_func,
        "patches/rules/wasm.json",
        &json!({
            "wasm_providers": {
                "battle.damage": { "module": "wasm/global.wasm", "export": "calc" }
            }
        }),
    );
    let err = load_paths(&base, &[non_func]).unwrap_err().to_string();
    assert!(err.contains("not a WebAssembly function"), "{err}");

    // 8. `PackKind::Base` root declaring executable `rules/*.json` with wasm_providers fails closed.
    let base_wasm = _scratch.join("base-wasm");
    write_synthetic_pack(&base_wasm);
    fs::create_dir_all(base_wasm.join("wasm")).unwrap();
    fs::write(base_wasm.join("wasm/damage.wasm"), &wasm_good).unwrap();
    write_json(
        &base_wasm,
        "rules/wasm.json",
        &json!({
            "wasm_providers": {
                "battle.damage": { "module": "wasm/damage.wasm", "export": "calc_dmg" }
            }
        }),
    );
    let err = load_paths(&base_wasm, &[]).unwrap_err().to_string();
    assert!(err.contains("base root"), "{err}");
}

#[test]
fn presentation_themes_audio_cues_and_shaders_preserve_vanilla_saves_and_validate() {
    let (_scratch, base, mods) = synthetic("presentation-phase4");

    let pres_mod = init_mod(&mods, "pres-mod", &json!({}));
    write_json(
        &pres_mod,
        "patches/themes/hud.json",
        &json!({
            "colors": { "hud.bg": "#112233ee", "hud.accent": "#ffaa00" },
            "spacing": { "hud.gap": 12 },
            "borders": { "hud.radius": 4 },
            "fonts": { "hud.main": "fonts/custom" }
        }),
    );
    write_json(
        &pres_mod,
        "patches/audio_cues/soundtrack.json",
        &json!({
            "cues": {
                "bgm.title": {
                    "bus": "music",
                    "asset_stem": "audio/bgm/missing_primary",
                    "fallback_stem": "audio/bgm/title_alt",
                    "volume_pct": 125,
                    "pitch_cents": -100,
                    "looping": true
                }
            }
        }),
    );
    fs::create_dir_all(pres_mod.join("assets/audio/bgm")).unwrap();
    fs::write(pres_mod.join("assets/audio/bgm/title_alt.ogg"), b"stub").unwrap();
    fs::create_dir_all(pres_mod.join("assets/shaders")).unwrap();
    fs::write(
        pres_mod.join("assets/shaders/post.crt.wgsl"),
        r#"
struct ModOverlayUniform { dims: vec4<f32>, params: vec4<f32> }
@group(2) @binding(0) var<uniform> overlay: ModOverlayUniform;
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    let _dims = overlay.dims;
    return vec4<f32>(0.0, 0.0, 0.0, 0.05);
}
"#,
    )
    .unwrap();
    fs::create_dir_all(pres_mod.join("assets/fonts")).unwrap();
    fs::write(pres_mod.join("assets/fonts/custom.ttf"), b"font-bytes").unwrap();

    let (overlay, _) = load_paths(&base, std::slice::from_ref(&pres_mod)).unwrap();
    // All presentation-only families & assets MUST keep SaveScope::Vanilla!
    assert_eq!(overlay.save_plan().scope, SaveScope::Vanilla);

    let pres = overlay.compiled_presentation();
    assert_eq!(
        pres.theme.color("hud.accent"),
        Some(kit_ui::Rgba8::new(0xFF, 0xAA, 0x00, 0xFF))
    );
    assert_eq!(pres.theme.spacing("hud.gap"), Some(12));
    assert!(pres.all_shader_diagnostics().is_empty());
    let post = pres.shaders.resolve(SLOT_POST_CRT).unwrap();
    assert_eq!(post.owner.map(PackId::as_str), Some("pres-mod"));

    // Audio cue resolves via fallback_stem when primary is absent.
    let (cue, disk_path) = overlay
        .resolve_audio_cue("bgm.title")
        .expect("fallback stem should resolve");
    assert!(cue.used_fallback);
    assert_eq!(cue.volume_pct, 125);
    assert_eq!(cue.pitch_cents, -100);
    assert!(disk_path.ends_with("assets/audio/bgm/title_alt.ogg"));

    // Invalid UTF-8 shader fails closed to built-in and preserves real diagnostic (no NUL fabrication).
    let bad_utf8_mod = init_mod(&mods, "bad-utf8-shader", &json!({}));
    fs::create_dir_all(bad_utf8_mod.join("assets/shaders")).unwrap();
    fs::write(
        bad_utf8_mod.join("assets/shaders/post.crt.wgsl"),
        [0xFF, 0xFE, 0xFD],
    )
    .unwrap();
    let (bad_utf8_overlay, _) = load_paths(&base, &[bad_utf8_mod]).unwrap();
    assert_eq!(bad_utf8_overlay.save_plan().scope, SaveScope::Vanilla);
    let bad_pres = bad_utf8_overlay.compiled_presentation();
    assert!(
        bad_pres
            .shaders
            .resolve(SLOT_POST_CRT)
            .unwrap()
            .owner
            .is_none(),
        "invalid UTF-8 shader must fall back to built-in"
    );
    let diags = bad_pres.all_shader_diagnostics();
    assert_eq!(diags.len(), 1);
    assert!(
        diags[0].errors[0].to_string().contains("UTF-8"),
        "{:?}",
        diags[0]
    );

    // Oversized WGSL (> 64 KiB) fails closed via BoundedPackSource and preserves size diagnostic.
    let huge_wgsl_mod = init_mod(&mods, "huge-wgsl", &json!({}));
    fs::create_dir_all(huge_wgsl_mod.join("assets/shaders")).unwrap();
    fs::write(
        huge_wgsl_mod.join("assets/shaders/post.crt.wgsl"),
        vec![b' '; MAX_WGSL_BYTES + 16],
    )
    .unwrap();
    let (huge_overlay, _) = load_paths(&base, &[huge_wgsl_mod]).unwrap();
    let huge_diags = huge_overlay
        .compiled_presentation()
        .all_shader_diagnostics();
    assert_eq!(huge_diags.len(), 1);
    assert!(
        huge_diags[0].errors[0]
            .to_string()
            .contains("exceeds maximum allowed size"),
        "{:?}",
        huge_diags[0]
    );

    // Unordered theme color conflict is rejected cleanly.
    let rival_theme = init_mod(&mods, "rival-theme", &json!({}));
    write_json(
        &rival_theme,
        "patches/themes/other.json",
        &json!({ "colors": { "hud.accent": "#00ff00" } }),
    );
    let err = load_paths(&base, &[pres_mod, rival_theme])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("both define") && err.contains("load_after"),
        "{err}"
    );
}

/// Builds a `.wasm` module importing a single function `(module, name)` with the
/// given Wasm function type bytes (e.g. `[0x60, 1, 0x7F, 1, 0x7F]`) and
/// exporting `calc: (i32, i32, i32, i32) -> i32`.
fn wasm_with_import(imp_mod: &str, imp_name: &str, imp_sig: &[u8]) -> Vec<u8> {
    let mut out = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    let mut types = vec![2];
    types.extend_from_slice(imp_sig);
    types.extend_from_slice(&[0x60, 4, 0x7F, 0x7F, 0x7F, 0x7F, 1, 0x7F]);
    push_section(&mut out, 1, &types);

    let mut imp = vec![1];
    push_str(&mut imp, imp_mod);
    push_str(&mut imp, imp_name);
    imp.extend_from_slice(&[0x00, 0]);
    push_section(&mut out, 2, &imp);

    push_section(&mut out, 3, &[1, 1]);
    let mut exp = vec![1];
    push_str(&mut exp, "calc");
    exp.extend_from_slice(&[0x00, 1]);
    push_section(&mut out, 7, &exp);
    let body = [0u8, 0x20, 0x03, 0x0B];
    let mut code = vec![1];
    push_uleb(&mut code, body.len());
    code.extend_from_slice(&body);
    push_section(&mut out, 10, &code);
    out
}

#[test]
fn round1_bounded_discovery_toctou_symlinks_wgsl_interface_theme_attribution_and_wasm_checks() {
    let (_scratch, base, mods) = synthetic("round1-regressions");

    // 1. Oversized mod.json (>1 MiB) in Selection::Folder is recorded in unreadable
    //    without preventing valid sibling mods from loading.
    let valid_mod = init_mod(&mods, "valid-sibling", &json!({}));
    let huge_manifest_dir = mods.join("huge-manifest");
    fs::create_dir_all(&huge_manifest_dir).unwrap();
    fs::write(
        huge_manifest_dir.join("mod.json"),
        vec![b' '; MAX_MANIFEST_BYTES + 32],
    )
    .unwrap();
    let folder_cat = ModCatalog::scan(&base, &Selection::Folder(mods.clone())).unwrap();
    assert!(
        folder_cat
            .unreadable()
            .iter()
            .any(|u| u.error.to_string().contains("exceeds maximum allowed size")),
        "oversized mod.json in folder must be rejected by bounded scan: {:?}",
        folder_cat.unreadable()
    );
    assert!(
        folder_cat
            .mods()
            .any(|m| m.pack.manifest.id.as_str() == "valid-sibling"),
        "valid sibling mod must still be discovered"
    );
    let _ = valid_mod;

    // 2. TOCTOU manifest mutation between ModCatalog::scan and load_validated fails closed.
    let toctou_mod = _scratch.join("toctou-mod");
    write_wasm_overlay(&toctou_mod, "toctou-mod", &[], json!({}));
    let toctou_cat = ModCatalog::scan(&base, &Selection::Paths(vec![toctou_mod.clone()])).unwrap();
    let toctou_plan = toctou_cat.plan(&ModSettings::default());
    // Mutate mod.json on disk after discovery to grant capabilities!
    write_wasm_overlay(&toctou_mod, "toctou-mod", &[CAP_SIM_BATTLE], json!({}));
    let err = toctou_cat.load_validated(&toctou_plan).unwrap_err();
    assert!(
        err.to_string()
            .contains("changed on disk between discovery and mount"),
        "TOCTOU manifest mutation must fail closed: {err}"
    );

    // 3. Symlinked runtime asset / audio cue is rejected by BoundedPackSource on Unix.
    #[cfg(unix)]
    {
        let sym_mod = _scratch.join("sym-audio-mod");
        init_mod_dir(
            &sym_mod,
            &json!({
                "schema_version": 1,
                "id": "sym-audio-mod",
                "name": "Sym Audio",
                "version": "1.0.0",
                "kind": "overlay"
            }),
        )
        .unwrap();
        let outside = _scratch.join("outside.wav");
        fs::write(&outside, b"RIFF0000WAVE").unwrap();
        fs::create_dir_all(sym_mod.join("assets/audio/custom")).unwrap();
        std::os::unix::fs::symlink(&outside, sym_mod.join("assets/audio/custom/leak.wav")).unwrap();
        write_json(
            &sym_mod,
            "patches/audio_cues/cues.json",
            &json!({
                "cues": {
                    "bgm.title": {
                        "bus": "music",
                        "asset_stem": "audio/custom/leak"
                    }
                }
            }),
        );
        // Either mount rejects the symlink during listing or bounded audio read rejects it.
        if let Ok((sym_overlay, _)) = load_paths(&base, &[sym_mod]) {
            let err = sym_overlay
                .read_asset_bytes("audio/custom/leak.wav")
                .unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{err}");
            if let Some((_, _, res)) = sym_overlay.resolve_audio_cue_bounded("bgm.title") {
                assert!(res.is_err(), "symlinked audio cue read must fail");
            }
        }
    }

    // 4. Shared WGSL interface validator rejects bad binding, bad output location,
    //    and out-of-range fragment input @location(9) directly in psiv-data.
    assert!(
        validate_psiv_wgsl_interface(
            SLOT_POST_CRT,
            "@group(0) @binding(0) var<uniform> u: vec4<f32>; @fragment fn fs_main() -> @location(0) vec4<f32> { return u; }"
        )
        .is_err()
    );
    assert!(
        validate_psiv_wgsl_interface(
            SLOT_POST_CRT,
            "@fragment fn fs_main() -> @location(1) vec4<f32> { return vec4<f32>(0.0); }"
        )
        .is_err()
    );
    assert!(
        validate_psiv_wgsl_interface(
            SLOT_POST_CRT,
            "@fragment fn fs_main(@location(9) bad: vec4<f32>) -> @location(0) vec4<f32> { return bad; }"
        )
        .is_err()
    );

    // 5. Category-specific theme validation & multi-contributor LimitExceeded attribution.
    let fonts_a = _scratch.join("fonts-a");
    let fonts_b = _scratch.join("fonts-b");
    let mut map_a = serde_json::Map::new();
    let mut map_b = serde_json::Map::new();
    for i in 0..20 {
        map_a.insert(format!("font.a{i}"), json!(format!("fonts/a{i}")));
        map_b.insert(format!("font.b{i}"), json!(format!("fonts/b{i}")));
    }
    init_mod_dir(
        &fonts_a,
        &json!({"schema_version":1,"id":"fonts-a","name":"Fonts A","version":"1.0.0","kind":"overlay"}),
    )
    .unwrap();
    write_json(
        &fonts_a,
        "patches/themes/a.json",
        &json!({ "fonts": map_a }),
    );
    init_mod_dir(
        &fonts_b,
        &json!({"schema_version":1,"id":"fonts-b","name":"Fonts B","version":"1.0.0","kind":"overlay","load_after":["fonts-a"]}),
    )
    .unwrap();
    write_json(
        &fonts_b,
        "patches/themes/b.json",
        &json!({ "fonts": map_b }),
    );
    let limit_err = load_paths(&base, &[fonts_a, fonts_b])
        .unwrap_err()
        .to_string();
    assert!(
        limit_err.contains("contributing packs:")
            && limit_err.contains("fonts-a")
            && limit_err.contains("fonts-b"),
        "aggregate theme limit error must list all contributing packs: {limit_err}"
    );

    // Category-specific metric validation: valid color "hud.gap" + out-of-range border "hud.gap"
    // attributes strictly to the border writer, not the color writer.
    let color_owner = _scratch.join("color-owner");
    let border_owner = _scratch.join("border-owner");
    init_mod_dir(
        &color_owner,
        &json!({"schema_version":1,"id":"color-owner","name":"Color","version":"1.0.0","kind":"overlay"}),
    )
    .unwrap();
    write_json(
        &color_owner,
        "patches/themes/c.json",
        &json!({ "colors": { "hud.gap": "#112233" } }),
    );
    init_mod_dir(
        &border_owner,
        &json!({"schema_version":1,"id":"border-owner","name":"Border","version":"1.0.0","kind":"overlay","load_after":["color-owner"]}),
    )
    .unwrap();
    write_json(
        &border_owner,
        "patches/themes/b.json",
        &json!({ "borders": { "hud.gap": 9999 } }),
    );
    let cat_err = load_paths(&base, &[color_owner, border_owner])
        .unwrap_err()
        .to_string();
    assert!(
        cat_err.contains("border-owner") && !cat_err.contains("color-owner"),
        "category-specific theme error must blame border-owner only: {cat_err}"
    );

    // 6. Explicit `{"call_fuel": {"$unset": true}}` split ownership is rejected (distinct from null).
    let wasm_good = wasm_add_delta("calc_dmg", 15);
    let base_wasm_mod = _scratch.join("wasm-unset-base");
    write_wasm_overlay(
        &base_wasm_mod,
        "wasm-unset-base",
        &[CAP_SIM_BATTLE, CAP_WASM_BATTLE],
        json!({}),
    );
    fs::create_dir_all(base_wasm_mod.join("assets/wasm")).unwrap();
    fs::write(base_wasm_mod.join("assets/wasm/damage.wasm"), &wasm_good).unwrap();
    write_json(
        &base_wasm_mod,
        "patches/rules/wasm.json",
        &json!({
            "wasm_providers": {
                "battle.damage": {
                    "module": "wasm/damage.wasm",
                    "export": "calc_dmg",
                    "call_fuel": 25000
                }
            }
        }),
    );
    let unset_fuel = _scratch.join("wasm-unset-fuel");
    write_wasm_overlay(
        &unset_fuel,
        "wasm-unset-fuel",
        &[CAP_SIM_BATTLE, CAP_WASM_BATTLE],
        json!({ "load_after": ["wasm-unset-base"] }),
    );
    write_json(
        &unset_fuel,
        "patches/rules/wasm.json",
        &json!({
            "wasm_providers": {
                "battle.damage": {
                    "call_fuel": { "$unset": true }
                }
            }
        }),
    );
    let err = load_paths(&base, &[base_wasm_mod, unset_fuel])
        .unwrap_err()
        .to_string();
    assert!(err.contains("split ownership"), "{err}");

    // 7. Malformed WASM imports rejected (non-psiv module, unknown psiv function, wrong signature).
    for (label, imp_mod, imp_name, sig) in [
        (
            "foreign-ns",
            "wasi_snapshot_preview1",
            "fd_write",
            &[0x60u8, 1, 0x7F, 1, 0x7F][..],
        ),
        (
            "unknown-fn",
            "psiv",
            "set_secret_flag",
            &[0x60u8, 1, 0x7F, 1, 0x7F][..],
        ),
        (
            "wrong-sig",
            "psiv",
            "read_context_field",
            &[0x60u8, 2, 0x7F, 0x7F, 1, 0x7F][..],
        ),
    ] {
        let bad_imp = _scratch.join(format!("wasm-bad-imp-{label}"));
        write_wasm_overlay(
            &bad_imp,
            &format!("wasm-bad-imp-{label}"),
            &[CAP_SIM_BATTLE, CAP_WASM_BATTLE],
            json!({}),
        );
        fs::create_dir_all(bad_imp.join("assets/wasm")).unwrap();
        fs::write(
            bad_imp.join("assets/wasm/bad.wasm"),
            wasm_with_import(imp_mod, imp_name, sig),
        )
        .unwrap();
        write_json(
            &bad_imp,
            "patches/rules/wasm.json",
            &json!({
                "wasm_providers": {
                    "battle.damage": { "module": "wasm/bad.wasm", "export": "calc" }
                }
            }),
        );
        assert!(
            load_paths(&base, &[bad_imp]).is_err(),
            "malformed WASM import case `{label}` must be rejected"
        );
    }
}
