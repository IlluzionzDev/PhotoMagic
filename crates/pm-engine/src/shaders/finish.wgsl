// Rounds a finished tile for a file. With 8 bits, noise of half a rounding step
// either way stops smooth skies from showing bands: each pixel is rounded up
// exactly as often as its light lies above the step below it, so areas keep the
// light they had, and what is exactly on a step stays there.

struct Params {
    offset: vec4u,      // where this tile sits in the picture, and its margin
    peak: vec4f,        // the light that the largest number stands for; 1 is white
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var output: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(3) var deep_output: texture_storage_2d<rgba16uint, write>;

// PCG hash (Jarzynski and Olano, 2020).
fn hash(v: vec3u) -> vec3u {
    var x = v * 1664525u + 1013904223u;
    x.x += x.y * x.z; x.y += x.z * x.x; x.z += x.x * x.y;
    x ^= x >> vec3u(16u);
    x.x += x.y * x.z; x.y += x.z * x.x; x.z += x.x * x.y;
    return x;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(output)) { return; }
    let colour = textureLoad(source, id.xy + p.offset.z, 0).rgb;
    let at = id.xy + p.offset.xy;
    let even = vec3f(hash(vec3u(at, 1u))) / 4294967295.0;
    // Pure black and white stay pure, give or take rounding.
    let pure = (colour <= vec3f(0.0)) | (colour >= vec3f(0.9975));
    let noise = select(even - 0.5, vec3f(0.0), pure);
    textureStore(output, id.xy, vec4f(colour + noise / 255.0, 1.0));
}

fn encode(x: vec3f) -> vec3f {
    let high = 1.055 * pow(max(x, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055;
    return select(high, x * 12.92, x <= vec3f(0.0031308));
}
fn decode(x: vec3f) -> vec3f {
    return select(pow((max(x, vec3f(0.0)) + 0.055) / 1.055, vec3f(2.4)), x / 12.92,
        x <= vec3f(0.04045));
}

// 16 bits, for further work before the file is written.
@compute @workgroup_size(8, 8)
fn deep(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(deep_output)) { return; }
    var colour = textureLoad(source, id.xy + p.offset.z, 0).rgb;
    if p.peak.x > 1.0 { colour = encode(decode(colour) / p.peak.x); }
    colour = clamp(colour, vec3f(0.0), vec3f(1.0));
    textureStore(deep_output, id.xy, vec4u(vec3u(round(colour * 65535.0)), 65535u));
}
