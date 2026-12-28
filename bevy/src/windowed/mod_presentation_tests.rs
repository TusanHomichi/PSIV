//! Tests for Bevy Phase 4 presentation mods: `ThemePalette` + `UiTrustZone`
//! isolation (live `CornerHud` vs immutable `TrustedOverlay`), Naga WGSL
//! validation + `ValidateShader::Enabled` + fail-closed `ModOverlayQuad`
//! visibility, and `psiv-bevy mods` CLI with Naga shader diagnostics.

use std::fs;
use std::path::PathBuf;

use bevy::prelude::*;
use bevy::shader::ValidateShader;
use kit_bevy_shell::presentation::{ShaderOverrides, ThemePalette, rgba8_to_color};
use kit_ui::{Rgba8, ShaderError, UiTrustZone};
use psiv_data::GraphicsSettings;
use psiv_data::mods::{SLOT_POST_CRT, Selection, init_mod_dir, load_paths};
use psiv_pack::mods_report::{inspect_stack, validate_stack};
use serde_json::json;

use super::{
    BattleOverlayQuad, MOD_POST_CRT_SHADER, ModOverlayState, PostCrtOverlayQuad,
    apply_pack_presentation, install_mod_presentation, validate_wgsl_with_naga,
};
use crate::controls::default_sandbox_pack;
use crate::windowed::presentation::DisplayPresentationSettings;

fn unique_temp(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "psiv-bevy-mod-pres-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ))
}

#[test]
fn naga_validator_accepts_valid_overlay_and_rejects_bad_types_outputs_and_bindings() {
    let good = r#"
struct ModOverlayUniform {
    dims: vec4<f32>,
    params: vec4<f32>,
}
@group(2) @binding(0) var<uniform> overlay: ModOverlayUniform;

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    let _dims = overlay.dims;
    return vec4<f32>(0.1, 0.2, 0.3, 0.15);
}
"#;
    assert!(validate_wgsl_with_naga(SLOT_POST_CRT, good).is_ok());

    // Naga type error (returns f32 instead of vec4<f32>).
    let bad_type = r#"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return 1.0;
}
"#;
    let err = validate_wgsl_with_naga(SLOT_POST_CRT, bad_type).unwrap_err();
    assert!(
        err.contains("Naga validation") || err.contains("parse"),
        "{err}"
    );

    // Wrong output location (@location(1) instead of @location(0)).
    let bad_loc = r#"
@fragment
fn fs_main() -> @location(1) vec4<f32> {
    return vec4<f32>(0.0);
}
"#;
    let err = validate_wgsl_with_naga(SLOT_POST_CRT, bad_loc).unwrap_err();
    assert!(err.contains("@location(0) vec4<f32>"), "{err}");

    // Disallowed binding group/index (@group(0) @binding(0)).
    let bad_binding = r#"
struct U { v: vec4<f32> }
@group(0) @binding(0) var<uniform> u: U;
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return u.v;
}
"#;
    let err = validate_wgsl_with_naga(SLOT_POST_CRT, bad_binding).unwrap_err();
    assert!(err.contains("unsupported resource binding"), "{err}");

    // Oversized uniform (> 32 bytes / ModOverlayUniform) rejected by Naga Layouter.
    let big_uniform = r#"
struct TooBig { a: vec4<f32>, b: vec4<f32>, c: vec4<f32> }
@group(2) @binding(0) var<uniform> big: TooBig;
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return big.c;
}
"#;
    let err = validate_wgsl_with_naga(SLOT_POST_CRT, big_uniform).unwrap_err();
    assert!(err.contains("exceeds"), "{err}");

    // Invalid fragment inputs: Rectangle Mesh2d lacks @location(3), @location(4),
    // and @location(9), and enforces exact types + non-flat float interpolation.
    for (label, wgsl) in [
        (
            "location(3)",
            "@fragment fn fs_main(@location(3) extra: vec4<f32>) -> @location(0) vec4<f32> { return extra; }",
        ),
        (
            "location(4)",
            "@fragment fn fs_main(@location(4) extra: vec4<f32>) -> @location(0) vec4<f32> { return extra; }",
        ),
        (
            "location(9)",
            "@fragment fn fs_main(@location(9) extra: vec4<f32>) -> @location(0) vec4<f32> { return extra; }",
        ),
        (
            "wrong uv type",
            "@fragment fn fs_main(@location(2) uv: vec4<f32>) -> @location(0) vec4<f32> { return uv; }",
        ),
        (
            "wrong world_position type",
            "@fragment fn fs_main(@location(0) pos: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(pos, 0.0, 1.0); }",
        ),
        (
            "flat interpolation on uv",
            "@fragment fn fs_main(@location(2) @interpolate(flat) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(uv, 0.0, 1.0); }",
        ),
        (
            "linear interpolation on uv",
            "@fragment fn fs_main(@location(2) @interpolate(linear) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(uv, 0.0, 1.0); }",
        ),
        (
            "centroid sampling on uv",
            "@fragment fn fs_main(@location(2) @interpolate(perspective, centroid) uv: vec2<f32>) -> @location(0) vec4<f32> { return vec4<f32>(uv, 0.0, 1.0); }",
        ),
        (
            "duplicate fragment entry point",
            "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }\n@fragment fn fs_other() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
        ),
    ] {
        let err = validate_wgsl_with_naga(SLOT_POST_CRT, wgsl)
            .expect_err(&format!("expected Naga rejection for `{label}`"));
        assert!(!err.is_empty(), "{label}: {err}");
    }

    // Valid Rectangle Mesh2d inputs (@builtin(position), @builtin(front_facing), @location(0..=2)) succeed.
    let valid_rect_inputs = r#"
@fragment
fn fs_main(
    @builtin(position) pos: vec4<f32>,
    @builtin(front_facing) ff: bool,
    @location(0) world_pos: vec4<f32>,
    @location(1) world_norm: vec3<f32>,
    @location(2) uv: vec2<f32>,
) -> @location(0) vec4<f32> {
    let _p = pos;
    let _f = ff;
    let _w = world_pos;
    let _n = world_norm;
    return vec4<f32>(uv, 0.0, 1.0);
}
"#;
    assert!(
        validate_wgsl_with_naga(SLOT_POST_CRT, valid_rect_inputs).is_ok(),
        "valid Rectangle Mesh2d inputs must pass Naga validation"
    );
}

#[test]
fn mod_presentation_enforces_trust_zones_naga_fallback_and_hidden_default_quads() {
    let root = unique_temp("trust-and-shader");
    fs::create_dir_all(&root).unwrap();
    let sandbox = default_sandbox_pack();

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.init_resource::<ButtonInput<KeyCode>>();
    app.insert_resource(DisplayPresentationSettings::from_graphics(
        &GraphicsSettings::default(),
        false,
    ));
    install_mod_presentation(&mut app);
    app.update();

    // Unmodified: overlay quads stay hidden and built-in shader has ValidateShader::Enabled.
    {
        let world = app.world_mut();
        let state = world.resource::<ModOverlayState>();
        assert!(!state.post_crt_active);
        assert!(!state.battle_overlay_active);
        let post_vis = *world
            .query_filtered::<&Visibility, With<PostCrtOverlayQuad>>()
            .single(world)
            .unwrap();
        let battle_vis = *world
            .query_filtered::<&Visibility, With<BattleOverlayQuad>>()
            .single(world)
            .unwrap();
        assert_eq!(post_vis, Visibility::Hidden);
        assert_eq!(battle_vis, Visibility::Hidden);
        let shader = world
            .resource::<Assets<Shader>>()
            .get(&MOD_POST_CRT_SHADER)
            .unwrap();
        assert!(matches!(shader.validate_shader, ValidateShader::Enabled));
    }

    let trusted_bg_before = app.world().resource::<ThemePalette>().color(
        UiTrustZone::TrustedOverlay,
        "panel.bg",
        Color::BLACK,
    );

    // 1. Valid theme + Naga-valid post.crt shader activates PostCrtOverlayQuad and restyles Moddable only.
    let good_mod = root.join("good-pres");
    init_mod_dir(
        &good_mod,
        &json!({
            "schema_version": 1,
            "id": "good-pres",
            "name": "Good Presentation",
            "version": "1.0.0",
            "kind": "overlay"
        }),
    )
    .unwrap();
    fs::create_dir_all(good_mod.join("patches/themes")).unwrap();
    fs::write(
        good_mod.join("patches/themes/hud.json"),
        serde_json::to_vec(&json!({
            "colors": {
                "hud.bg": "#ff0000ff",
                "panel.bg": "#00ff00ff"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::create_dir_all(good_mod.join("assets/shaders")).unwrap();
    fs::write(
        good_mod.join("assets/shaders/post.crt.wgsl"),
        r#"
struct ModOverlayUniform { dims: vec4<f32>, params: vec4<f32> }
@group(2) @binding(0) var<uniform> overlay: ModOverlayUniform;
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    let _dims = overlay.dims;
    return vec4<f32>(0.0, 0.0, 0.0, 0.08);
}
"#,
    )
    .unwrap();

    let (overlay, _) = load_paths(&sandbox, &[good_mod]).unwrap();
    apply_pack_presentation(app.world_mut(), &overlay);
    app.update();

    {
        let world = app.world_mut();
        let palette = world.resource::<ThemePalette>();
        assert_eq!(
            palette.color(UiTrustZone::Moddable, "hud.bg", Color::BLACK),
            rgba8_to_color(Rgba8::new(255, 0, 0, 255))
        );
        // Protected TrustedOverlay MUST remain 100% immutable!
        assert_eq!(
            palette.color(UiTrustZone::TrustedOverlay, "panel.bg", Color::BLACK),
            trusted_bg_before
        );
        let state = world.resource::<ModOverlayState>();
        assert!(state.post_crt_active);
        let post_vis = *world
            .query_filtered::<&Visibility, With<PostCrtOverlayQuad>>()
            .single(world)
            .unwrap();
        assert_eq!(post_vis, Visibility::Inherited);
        let shader = world
            .resource::<Assets<Shader>>()
            .get(&MOD_POST_CRT_SHADER)
            .unwrap();
        assert!(matches!(shader.validate_shader, ValidateShader::Enabled));
    }

    // 2. Statically valid WGSL that fails Naga type validation triggers mark_compile_failed and hides quad.
    let naga_bad_mod = root.join("naga-bad");
    init_mod_dir(
        &naga_bad_mod,
        &json!({
            "schema_version": 1,
            "id": "naga-bad",
            "name": "Naga Bad",
            "version": "1.0.0",
            "kind": "overlay"
        }),
    )
    .unwrap();
    fs::create_dir_all(naga_bad_mod.join("assets/shaders")).unwrap();
    fs::write(
        naga_bad_mod.join("assets/shaders/post.crt.wgsl"),
        r#"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return 42.0;
}
"#,
    )
    .unwrap();

    let (bad_overlay, _) = load_paths(&sandbox, std::slice::from_ref(&naga_bad_mod)).unwrap();
    apply_pack_presentation(app.world_mut(), &bad_overlay);
    app.update();

    {
        let world = app.world_mut();
        let state = world.resource::<ModOverlayState>();
        assert!(!state.post_crt_active);
        let post_vis = *world
            .query_filtered::<&Visibility, With<PostCrtOverlayQuad>>()
            .single(world)
            .unwrap();
        assert_eq!(post_vis, Visibility::Hidden);
        let overrides = world.resource::<ShaderOverrides>();
        assert!(overrides.resolve(SLOT_POST_CRT).unwrap().used_fallback);
        assert!(overrides.diagnostics().iter().any(|d| {
            d.owner.as_str() == "naga-bad"
                && d.errors
                    .iter()
                    .any(|e| matches!(e, ShaderError::CompileFailed { .. }))
        }));
    }

    // 3. Unified mods report with Naga validator surfaces backend shader warnings.
    let inspect = inspect_stack(
        &sandbox,
        &Selection::Paths(vec![naga_bad_mod.clone()]),
        validate_wgsl_with_naga,
    );
    assert!(inspect.active_shaders.is_empty());
    assert!(
        inspect
            .warnings
            .iter()
            .any(|w| w.contains("backend validation failed")),
        "{:?}",
        inspect.warnings
    );

    let strict_val = validate_stack(
        &sandbox,
        &Selection::Paths(vec![naga_bad_mod]),
        true,
        validate_wgsl_with_naga,
    );
    assert!(!strict_val.base.ok);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn corner_hud_consumes_moddable_theme_palette_without_touching_trusted_overlay() {
    use crate::shell::{CornerHudFpsCard, CornerHudState, ShellInitialOverlay, install_shell};
    use kit_ui::{ThemeLimits, ThemeSpec};
    use psiv_data::PlayerSettings;

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.init_resource::<ButtonInput<KeyCode>>();
    let mut settings = PlayerSettings::default();
    settings.gameplay.show_fps_hud = true;
    install_mod_presentation(&mut app);
    install_shell(&mut app, settings, ShellInitialOverlay::None, None);

    let trusted_before = app.world().resource::<ThemePalette>().color(
        UiTrustZone::TrustedOverlay,
        "panel.bg",
        Color::BLACK,
    );
    let custom_bg = Rgba8::new(0x12, 0x34, 0x56, 0xFF);
    let mut overlay_theme = ThemeSpec::default();
    overlay_theme.colors.insert("hud.bg".to_owned(), custom_bg);
    overlay_theme
        .colors
        .insert("panel.bg".to_owned(), Rgba8::new(0xFF, 0x00, 0xFF, 0xFF));
    app.world_mut()
        .resource_mut::<ThemePalette>()
        .apply_mod_overlay(&overlay_theme, &ThemeLimits::default())
        .unwrap();
    app.world_mut()
        .resource_mut::<CornerHudState>()
        .set_suppressed(false);
    app.update();

    let world = app.world_mut();
    let bg = world
        .query_filtered::<&BackgroundColor, With<CornerHudFpsCard>>()
        .single(world)
        .unwrap();
    assert_eq!(bg.0, rgba8_to_color(custom_bg));
    assert_eq!(
        world.resource::<ThemePalette>().color(
            UiTrustZone::TrustedOverlay,
            "panel.bg",
            Color::BLACK
        ),
        trusted_before
    );
}

#[test]
fn unmodified_corner_hud_matches_shell_theme_constants_bit_for_bit() {
    use crate::shell::{
        BORDER_FOCUS, BORDER_GLASS, CornerHudFpsCard, CornerHudState, GLASS_SURFACE,
        ShellInitialOverlay, TEXT_CYAN, TEXT_GOLD, TEXT_WHITE, install_shell,
    };
    use psiv_data::PlayerSettings;

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.init_resource::<ButtonInput<KeyCode>>();
    let mut settings = PlayerSettings::default();
    settings.gameplay.show_fps_hud = true;
    install_mod_presentation(&mut app);
    install_shell(&mut app, settings, ShellInitialOverlay::None, None);
    app.world_mut()
        .resource_mut::<CornerHudState>()
        .set_suppressed(false);
    app.update();

    let world = app.world_mut();
    let palette = world.resource::<ThemePalette>();
    // Every default HUD token must preserve the exact shell/theme.rs constant bit-for-bit!
    assert_eq!(
        palette.color(UiTrustZone::Moddable, "hud.bg", GLASS_SURFACE),
        GLASS_SURFACE
    );
    assert_eq!(
        palette.color(UiTrustZone::Moddable, "hud.border", BORDER_GLASS),
        BORDER_GLASS
    );
    assert_eq!(
        palette.color(UiTrustZone::Moddable, "hud.accent", TEXT_CYAN),
        TEXT_CYAN
    );
    assert_eq!(
        palette.color(UiTrustZone::Moddable, "hud.text", TEXT_WHITE),
        TEXT_WHITE
    );
    assert_eq!(
        palette.color(UiTrustZone::Moddable, "hud.paused.text", TEXT_GOLD),
        TEXT_GOLD
    );
    assert_eq!(
        palette.color(UiTrustZone::Moddable, "hud.paused.border", BORDER_FOCUS),
        BORDER_FOCUS
    );
    let (bg, border) = world
        .query_filtered::<(&BackgroundColor, &BorderColor), With<CornerHudFpsCard>>()
        .single(world)
        .unwrap();
    assert_eq!(bg.0, GLASS_SURFACE);
    assert_eq!(*border, BorderColor::all(BORDER_GLASS));
}

#[test]
fn mod_overlay_quads_hide_on_effective_neutral_and_use_real_presentation_dims() {
    use super::PostCrtOverlayMaterial;
    use crate::windowed::presentation::{DisplayPresentationState, DisplayPresentationUniform};

    let root = unique_temp("effective-neutral-and-dims");
    fs::create_dir_all(&root).unwrap();
    let sandbox = default_sandbox_pack();

    let good_mod = root.join("good-shader");
    init_mod_dir(
        &good_mod,
        &json!({
            "schema_version": 1,
            "id": "good-shader",
            "name": "Good Shader",
            "version": "1.0.0",
            "kind": "overlay"
        }),
    )
    .unwrap();
    fs::create_dir_all(good_mod.join("assets/shaders")).unwrap();
    fs::write(
        good_mod.join("assets/shaders/post.crt.wgsl"),
        r#"
struct ModOverlayUniform { dims: vec4<f32>, params: vec4<f32> }
@group(2) @binding(0) var<uniform> overlay: ModOverlayUniform;
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    let _dims = overlay.dims;
    return vec4<f32>(0.0, 0.0, 0.0, 0.08);
}
"#,
    )
    .unwrap();
    let (overlay, _) = load_paths(&sandbox, &[good_mod]).unwrap();

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.init_resource::<ButtonInput<KeyCode>>();
    app.insert_resource(DisplayPresentationSettings::from_graphics(
        &GraphicsSettings::default(),
        false,
    ));
    let mut pres_state = DisplayPresentationState {
        material: Handle::default(),
        last_uniform: DisplayPresentationUniform {
            dims: Vec4::new(1280.0, 896.0, 320.0, 224.0),
            playfield_rect: Vec4::ZERO,
            modes: Vec4::ZERO,
            crt_tuning: Vec4::ZERO,
            glow_uv: Vec4::ZERO,
        },
        last_playfield: None,
        effective_neutral: false,
    };
    app.insert_resource(pres_state.clone());
    install_mod_presentation(&mut app);
    apply_pack_presentation(app.world_mut(), &overlay);
    app.update();

    // Active quad receives real physical dimensions from DisplayPresentationState.
    {
        let world = app.world_mut();
        let vis = *world
            .query_filtered::<&Visibility, With<PostCrtOverlayQuad>>()
            .single(world)
            .unwrap();
        assert_eq!(vis, Visibility::Inherited);
        let mat_handle = world
            .resource::<ModOverlayState>()
            .post_crt_material
            .clone();
        let mat = world
            .resource::<Assets<PostCrtOverlayMaterial>>()
            .get(&mat_handle)
            .unwrap();
        assert_eq!(mat.uniform.dims, Vec4::new(1280.0, 896.0, 320.0, 224.0));
    }

    // Latched renderer error sets effective_neutral = true -> mod quad hides automatically!
    pres_state.effective_neutral = true;
    app.insert_resource(pres_state);
    app.update();
    {
        let world = app.world_mut();
        let vis = *world
            .query_filtered::<&Visibility, With<PostCrtOverlayQuad>>()
            .single(world)
            .unwrap();
        assert_eq!(vis, Visibility::Hidden);
    }

    fs::remove_dir_all(&root).unwrap();
}
