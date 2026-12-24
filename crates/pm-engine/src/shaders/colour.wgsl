// Prepares photos that already have every colour at each pixel: merged ones, and
// finished pictures. What comes out is the same as after demosaicing.

struct Params {
    to_look: mat3x3f,       // the picture's colours to Display P3
    wb: vec4f,
    size: vec4u,
    // The curve to take off: its knee, contrast, white, and exposure as a factor.
    // A knee of 0 stands for a photo that has had no curve.
    curve: vec4f,
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var photo: texture_2d<f32>;
@group(0) @binding(2) var output: texture_storage_2d<rgba16float, write>;

fn decode(x: vec3f) -> vec3f {
    return select(pow((max(x, vec3f(0.0)) + 0.055) / 1.055, vec3f(2.4)), x / 12.92,
        x <= vec3f(0.04045));
}

// See curve.rs.
fn light(at: vec2i) -> vec4f {
    let texel = textureLoad(photo, clamp(at, vec2i(0), vec2i(p.size.xy) - 1), 0);
    if p.curve.x == 0.0 { return vec4f(max(texel.rgb * p.wb.rgb, vec3f(-0.05)), texel.a); }
    let y = clamp(p.to_look * decode(texel.rgb), vec3f(0.0), vec3f(1.0)) * p.curve.z;
    return vec4f(pow(p.curve.x * y / (1.0 - y), vec3f(1.0 / p.curve.y)) * p.curve.w, 0.0);
}

@compute @workgroup_size(8, 8)
fn full(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= p.size.xy) { return; }
    textureStore(output, id.xy, light(vec2i(id.xy)));
}

// Half the size. Odd sizes do not halve evenly, so each pixel takes its share.
@compute @workgroup_size(8, 8)
fn half(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(output);
    if any(id.xy >= size) { return; }
    let at = (vec2f(id.xy) + 0.5) * vec2f(p.size.xy) / vec2f(size) - 0.5;
    let first = vec2i(floor(at));
    let f = at - floor(at);
    let top = mix(light(first), light(first + vec2i(1, 0)), f.x);
    let bottom = mix(light(first + vec2i(0, 1)), light(first + 1), f.x);
    textureStore(output, id.xy, mix(top, bottom, f.y));
}
