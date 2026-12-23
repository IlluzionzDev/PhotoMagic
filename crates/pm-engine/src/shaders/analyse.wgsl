// Splits log brightness into a smooth base and fine detail with a guided
// filter (He, Sun and Tang, 2010), at two radii: a wide one for highlights and
// shadows, and a narrow one for clarity.
//
// It runs once per photo on a small copy. The output is the pair of linear
// coefficients (a, b) for each radius, so the full-resolution base is simply
// a * brightness + b. Exposure only shifts log brightness, so no slider needs
// this to run again.

struct Params {
    luma: vec4f,       // camera RGB to luminance
    airlight: vec4f,   // the colour of haze
    direction: vec2i,
    radius: vec2i,     // for channels .xy and .zw
}

const EPSILON = 0.25;

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var smooth_sampler: sampler;
@group(0) @binding(3) var output: texture_storage_2d<rgba32float, write>;
@group(0) @binding(4) var output_half: texture_storage_2d<rgba16float, write>;

fn log_luma(rgb: vec3f) -> f32 {
    return log2(max(dot(rgb, p.luma.xyz), 1.0 / 16384.0));
}

@compute @workgroup_size(8, 8)
fn prepare(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(output);
    if any(id.xy >= size) { return; }
    let uv = (vec2f(id.xy) + 0.5) / vec2f(size);
    let lod = log2(f32(textureDimensions(source).x) / f32(size.x));
    let i = log_luma(textureSampleLevel(source, smooth_sampler, uv, lod).rgb);
    textureStore(output, id.xy, vec4f(i, i * i, i, i * i));
}

fn box_blur(at: vec2i) -> vec4f {
    let last = vec2i(textureDimensions(source)) - 1;
    var sum = vec4f(0.0);
    let reach = max(p.radius.x, p.radius.y);
    for (var k = -reach; k <= reach; k++) {
        let value = textureLoad(source, clamp(at + k * p.direction, vec2i(0), last), 0);
        let inside = vec2<bool>(abs(k) <= p.radius.x, abs(k) <= p.radius.y);
        sum += select(vec4f(0.0), value, inside.xxyy);
    }
    let count = vec2f(p.radius * 2 + 1);
    return sum / count.xxyy;
}

// The darkest channel nearby, compared with haze: near 1 in thick haze.
@compute @workgroup_size(8, 8)
fn prepare_haze(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(output);
    if any(id.xy >= size) { return; }
    let lod = log2(f32(textureDimensions(source).x) / f32(size.x));
    var dark = 1.0;
    for (var y = -3; y <= 3; y++) {
        for (var x = -3; x <= 3; x++) {
            let uv = (vec2f(id.xy) + 0.5 + vec2f(vec2i(x, y)) * 1.5) / vec2f(size);
            let c = textureSampleLevel(source, smooth_sampler, uv, lod).rgb / p.airlight.rgb;
            dark = min(dark, min(c.r, min(c.g, c.b)));
        }
    }
    let uv = (vec2f(id.xy) + 0.5) / vec2f(size);
    let i = log_luma(textureSampleLevel(source, smooth_sampler, uv, lod).rgb);
    dark = max(dark, 0.0);
    textureStore(output, id.xy, vec4f(i, i * i, dark, i * dark));
}

@compute @workgroup_size(8, 8)
fn coefficients_haze(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(output)) { return; }
    let m = textureLoad(source, id.xy, 0);
    let a = (m.w - m.x * m.z) / (max(m.y - m.x * m.x, 0.0) + EPSILON);
    textureStore(output, id.xy, vec4f(a, m.z - a * m.x, 0.0, 0.0));
}

@compute @workgroup_size(8, 8)
fn blur(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(output)) { return; }
    textureStore(output, id.xy, box_blur(vec2i(id.xy)));
}

@compute @workgroup_size(8, 8)
fn coefficients(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(output)) { return; }
    let m = textureLoad(source, id.xy, 0);
    let variance = max(m.yw - m.xz * m.xz, vec2f(0.0));
    let a = variance / (variance + EPSILON);
    let b = m.xz * (1.0 - a);
    textureStore(output, id.xy, vec4f(a.x, b.x, a.y, b.y));
}

@compute @workgroup_size(8, 8)
fn blur_final(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(output_half)) { return; }
    textureStore(output_half, id.xy, box_blur(vec2i(id.xy)));
}
