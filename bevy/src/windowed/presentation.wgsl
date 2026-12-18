// Desktop post-processing shaders (Sharp Bilinear, CRT Subtle, CRT Classic,
// Composite Dither, Crisp Raw) and playfield pillarbox borders (Black,
// Algo Starfield, Ambient Glow) composited inside DisplayPresentationCamera's
// CompositingSpace::Srgb pass.

struct DisplayPresentationUniform {
    // xy = output physical size (px), zw = logical source size (320, 224)
    dims: vec4<f32>,
    // xy = playfield physical origin (px), zw = playfield physical size (px)
    playfield_rect: vec4<f32>,
    // x = shader preset (0..=4), y = pillarbox style (0..=2), z = neutral (0/1), w = falloff_span
    modes: vec4<f32>,
    // x = scanline_strength (0..1), y = curvature (0..1), z = vignette_strength (0..1), w = reserved
    crt_tuning: vec4<f32>,
    // xy = AmbientGlow viewport uv_min, zw = AmbientGlow viewport uv_max
    glow_uv: vec4<f32>,
}

@group(2) @binding(0) var scene_texture: texture_2d<f32>;
@group(2) @binding(1) var scene_sampler: sampler;
@group(2) @binding(2) var starfield_texture: texture_2d<f32>;
@group(2) @binding(3) var starfield_sampler: sampler;
@group(2) @binding(4) var<uniform> params: DisplayPresentationUniform;

const PI: f32 = 3.14159265;
const STARFIELD_SIZE: vec2<f32> = vec2<f32>(320.0, 200.0);
const GLASS_HAIRLINE_RGB: vec3<f32> = vec3<f32>(0.58, 0.75, 0.96);
const GLASS_HAIRLINE_ALPHA: f32 = 0.45;

fn linear_to_srgb_channel(c: f32) -> f32 {
    let clamped = clamp(c, 0.0, 1.0);
    if clamped <= 0.0031308 {
        return clamped * 12.92;
    }
    return 1.055 * pow(clamped, 1.0 / 2.4) - 0.055;
}

fn linear_to_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        linear_to_srgb_channel(rgb.r),
        linear_to_srgb_channel(rgb.g),
        linear_to_srgb_channel(rgb.b),
    );
}

fn load_scene_srgb(coord: vec2<i32>) -> vec3<f32> {
    let max_coord = max(vec2<i32>(textureDimensions(scene_texture, 0)) - vec2<i32>(1), vec2<i32>(0));
    let clamped = clamp(coord, vec2<i32>(0), max_coord);
    return linear_to_srgb(textureLoad(scene_texture, clamped, 0).rgb);
}

fn sample_scene_srgb(uv: vec2<f32>) -> vec3<f32> {
    let clamped = clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0));
    return linear_to_srgb(textureSampleLevel(scene_texture, scene_sampler, clamped, 0.0).rgb);
}

fn crt_mask(frag_x: f32, hi: f32, lo: f32) -> vec3<f32> {
    let sub = i32(floor(frag_x)) % 3;
    if sub == 0 {
        return vec3<f32>(hi, lo, lo);
    }
    if sub == 1 {
        return vec3<f32>(lo, hi, lo);
    }
    return vec3<f32>(lo, lo, hi);
}

@fragment
fn fragment(
    @builtin(position) position: vec4<f32>,
    @location(2) _uv: vec2<f32>,
) -> @location(0) vec4<f32> {
    let out_size = max(params.dims.xy, vec2<f32>(1.0));
    let source_size = max(params.dims.zw, vec2<f32>(1.0));
    let pf_origin = params.playfield_rect.xy;
    let pf_size = max(params.playfield_rect.zw, vec2<f32>(1.0));
    let px = floor(position.xy);
    let screen_uv = position.xy / out_size;
    let local_uv = (position.xy - pf_origin) / pf_size;

    // Compute screen-space derivative in uniform control flow before per-pixel branching.
    let sharp_pos = local_uv * source_size;
    let sharp_w = max(fwidth(sharp_pos), vec2<f32>(0.0001));

    let neutral = params.modes.z >= 0.5;
    let shader_mode = i32(params.modes.x + 0.5);
    let pillar_mode = i32(params.modes.y + 0.5);

    let in_x = px.x >= pf_origin.x && px.x < pf_origin.x + pf_size.x;
    let in_y = px.y >= pf_origin.y && px.y < pf_origin.y + pf_size.y;

    if in_x && in_y {
        if neutral || shader_mode <= 0 {
            let texel_coord = vec2<i32>(floor(clamp(local_uv, vec2<f32>(0.0), vec2<f32>(0.999999)) * source_size));
            return vec4<f32>(load_scene_srgb(texel_coord), 1.0);
        }

        if shader_mode == 1 {
            // Sharp Bilinear: fractional subpixel anti-shimmer blend matching post_process.rs.
            let texel = sharp_pos - vec2<f32>(0.5);
            let i0 = vec2<i32>(floor(texel));
            let f = fract(texel);
            let s = clamp((f - vec2<f32>(0.5)) / sharp_w + vec2<f32>(0.5), vec2<f32>(0.0), vec2<f32>(1.0));
            let c00 = load_scene_srgb(i0);
            let c10 = load_scene_srgb(i0 + vec2<i32>(1, 0));
            let c01 = load_scene_srgb(i0 + vec2<i32>(0, 1));
            let c11 = load_scene_srgb(i0 + vec2<i32>(1, 1));
            let col = mix(mix(c00, c10, s.x), mix(c01, c11, s.x), s.y);
            return vec4<f32>(col, 1.0);
        }

        let scan_strength = params.crt_tuning.x;
        let curvature = params.crt_tuning.y;
        let vig_strength = params.crt_tuning.z;

        if shader_mode == 2 {
            // CRT Subtle: light scanlines, soft RGB grille, gentle corner vignette.
            var col = sample_scene_srgb(local_uv);
            let scan = sin(local_uv.y * source_size.y * PI * 2.0);
            let line_mul = 1.0 - scan_strength * 0.35 * (0.5 - 0.5 * scan);
            let grille = crt_mask(position.x, 1.04, 0.98);
            let v = local_uv * (vec2<f32>(1.0) - local_uv.yx);
            let vig = pow(max(v.x * v.y * 16.0, 0.0), max(vig_strength * 0.45, 0.01));
            col = col * line_mul * grille * mix(1.0, vig, vig_strength) * 1.06;
            return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
        }

        if shader_mode == 3 {
            // CRT Classic: barrel warp, chromatic offset, scanlines, aperture grille, vignette.
            let centered = local_uv * 2.0 - vec2<f32>(1.0);
            let offset = centered.yx / mix(999.0, 3.2, clamp(curvature, 0.0, 1.0));
            let warped = (centered + centered * offset * offset) * 0.5 + vec2<f32>(0.5);
            if warped.x < 0.0 || warped.x > 1.0 || warped.y < 0.0 || warped.y > 1.0 {
                return vec4<f32>(0.0, 0.0, 0.0, 1.0);
            }
            let dx = vec2<f32>(0.4 / source_size.x, 0.0);
            var col = vec3<f32>(
                sample_scene_srgb(warped + dx).r,
                sample_scene_srgb(warped).g,
                sample_scene_srgb(warped - dx).b,
            );
            let scan = sin(warped.y * source_size.y * PI * 2.0);
            col = col * (1.0 - scan_strength * 0.55 * (0.5 - 0.5 * scan));
            col = col * crt_mask(position.x, 1.08, 0.96);
            let v = warped * (vec2<f32>(1.0) - warped.yx);
            let vig = pow(max(v.x * v.y * 16.0, 0.0), max(vig_strength * 0.75, 0.01));
            col = col * mix(1.0, vig, vig_strength) * 1.06;
            return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
        }

        // Composite Dither: 3-tap horizontal chroma blend + subtle scanlines.
        let step_x = vec2<f32>(0.75 / source_size.x, 0.0);
        let c0 = sample_scene_srgb(local_uv);
        let cl = sample_scene_srgb(local_uv - step_x);
        let cr = sample_scene_srgb(local_uv + step_x);
        var col = c0 * 0.50 + cl * 0.25 + cr * 0.25;
        let scan = sin(local_uv.y * source_size.y * PI * 2.0);
        col = col * (1.0 - scan_strength * 0.25 * (0.5 - 0.5 * scan)) * 1.06;
        return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
    }

    // Outside playfield rectangle: render Black, AlgoStarfield, or AmbientGlow borders.
    if neutral || pillar_mode <= 0 {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }

    if pillar_mode == 1 {
        let out_aspect = out_size.x / out_size.y;
        let tex_aspect = STARFIELD_SIZE.x / STARFIELD_SIZE.y;
        var star_uv = screen_uv;
        if out_aspect >= tex_aspect {
            star_uv.y = (screen_uv.y - 0.5) * (tex_aspect / out_aspect) + 0.5;
        } else {
            star_uv.x = (screen_uv.x - 0.5) * (out_aspect / tex_aspect) + 0.5;
        }
        let star_coord = clamp(
            vec2<i32>(floor(clamp(star_uv, vec2<f32>(0.0), vec2<f32>(0.999999)) * STARFIELD_SIZE)),
            vec2<i32>(0),
            vec2<i32>(STARFIELD_SIZE) - vec2<i32>(1),
        );
        var col = textureLoad(starfield_texture, star_coord, 0).rgb;
        let on_v_hairline = in_y && (px.x == pf_origin.x - 1.0 || px.x == pf_origin.x + pf_size.x);
        let on_h_hairline = in_x && (px.y == pf_origin.y - 1.0 || px.y == pf_origin.y + pf_size.y);
        if on_v_hairline || on_h_hairline {
            col = mix(col, GLASS_HAIRLINE_RGB, GLASS_HAIRLINE_ALPHA);
        }
        return vec4<f32>(col, 1.0);
    }

    // AmbientGlow: clamp to inner playfield edge, 8-tap blur, and distance falloff.
    let glow_min = params.glow_uv.xy;
    let glow_max = params.glow_uv.zw;
    let edge_vp = clamp(screen_uv, glow_min, glow_max);
    let pf_uv_min = pf_origin / out_size;
    let pf_uv_span = max(pf_size / out_size, vec2<f32>(0.001));
    let edge_scene = clamp((edge_vp - pf_uv_min) / pf_uv_span, vec2<f32>(0.002), vec2<f32>(0.998));

    let step_a = vec2<f32>(0.018);
    let step_b = vec2<f32>(0.036);
    var acc = sample_scene_srgb(edge_scene + vec2<f32>(-step_a.x, -step_a.y));
    acc += sample_scene_srgb(edge_scene + vec2<f32>(step_a.x, -step_a.y));
    acc += sample_scene_srgb(edge_scene + vec2<f32>(-step_a.x, step_a.y));
    acc += sample_scene_srgb(edge_scene + vec2<f32>(step_a.x, step_a.y));
    acc += sample_scene_srgb(edge_scene + vec2<f32>(-step_b.x, 0.0));
    acc += sample_scene_srgb(edge_scene + vec2<f32>(step_b.x, 0.0));
    acc += sample_scene_srgb(edge_scene + vec2<f32>(0.0, -step_b.y));
    acc += sample_scene_srgb(edge_scene + vec2<f32>(0.0, step_b.y));

    let dist = length(screen_uv - edge_vp);
    let t = clamp(dist / max(params.modes.w, 0.04), 0.0, 1.0);
    let falloff = smoothstep(0.0, 1.0, t);
    let dim_amount = 0.48;
    let mix_t = clamp(dim_amount + (1.0 - dim_amount) * falloff * 0.85, 0.0, 1.0);
    let base = vec3<f32>(0.03, 0.05, 0.11);
    return vec4<f32>(mix(acc * 0.125, base, mix_t), 1.0);
}
