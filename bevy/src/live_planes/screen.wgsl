// The camera uses CompositingSpace::Srgb, so textureLoad returns the
// gamma-encoded bytes in an unorm texture. Keep the final blend integral.
struct ScreenLayers {
    fills: array<vec4<u32>, 2>,
    cover: vec4<u32>,
    bounds: vec4<u32>,
    viewport: vec4<u32>,
    surface: vec4<u32>,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(2) var<uniform> layers: ScreenLayers;

fn over(dst: vec3<u32>, src: vec4<u32>) -> vec3<u32> {
    return (src.rgb * src.a + dst * (255u - src.a) + vec3(127u)) / 255u;
}

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let point = vec2<u32>(position.xy);
    let sample_color = textureLoad(source, point, 0);
    if (layers.fills[0].a | layers.fills[1].a | layers.cover.a) == 0u {
        return sample_color;
    }
    let origin = layers.viewport.xy;
    let size = select(layers.viewport.zw, textureDimensions(source),
                      layers.viewport.zw == vec2(0u));
    if any(point < origin) || any(point >= origin + size) {
        return sample_color;
    }
    let pixel = ((point - origin) * layers.surface.xy) / size;
    var rgb = vec3<u32>(round(sample_color.rgb * 255.0));
    for (var i = 0u; i < 2u; i++) {
        rgb = over(rgb, layers.fills[i]);
    }
    if all(pixel >= layers.bounds.xy) && all(pixel < layers.bounds.zw) {
        rgb = over(rgb, layers.cover);
    }
    return vec4(vec3<f32>(rgb) / 255.0, 1.0);
}
