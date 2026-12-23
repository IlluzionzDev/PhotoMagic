@group(0) @binding(0) var photo: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> bins: array<atomic<u32>, 768>;

// Every other pixel in each direction is plenty for a 256-step histogram.
@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let at = id.xy * 2u;
    if any(at >= textureDimensions(photo)) { return; }
    let c = textureLoad(photo, at, 0);
    if c.a == 0.0 { return; }
    let i = vec3u(clamp(c.rgb, vec3f(0.0), vec3f(1.0)) * 255.0 + 0.5);
    atomicAdd(&bins[i.r], 1u);
    atomicAdd(&bins[256u + i.g], 1u);
    atomicAdd(&bins[512u + i.b], 1u);
}
