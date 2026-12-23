// Rounds a finished tile to 8 bits for a file. A little noise, the same size as
// the rounding step, stops smooth skies from showing bands.

struct Params { offset: vec4u }   // where this tile sits in the picture, and its margin

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var output: texture_storage_2d<rgba8unorm, write>;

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
    let a = vec3f(hash(vec3u(at, 1u))) / 4294967295.0;
    let b = vec3f(hash(vec3u(at, 2u))) / 4294967295.0;
    // Pure black and white stay pure, give or take rounding.
    let pure = (colour <= vec3f(0.0)) | (colour >= vec3f(0.9975));
    let noise = select((a - b) * 0.5, vec3f(0.0), pure);
    textureStore(output, id.xy, vec4f(colour + noise / 255.0, 1.0));
}
