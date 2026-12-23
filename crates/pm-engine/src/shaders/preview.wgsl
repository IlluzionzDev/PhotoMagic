// Draws a camera preview (sRGB) where the finished photo will appear.

struct Params {
    srgb_to_display: mat3x3f,
    to_photo_x: vec4f,
    to_photo_y: vec4f,
    area: vec4f,
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var photo: texture_2d<f32>;
@group(0) @binding(2) var smooth_sampler: sampler;
@group(0) @binding(3) var output: texture_storage_2d<rgba16float, write>;

fn decode(x: vec3f) -> vec3f {
    return select(pow((x + 0.055) / 1.055, vec3f(2.4)), x / 12.92, x <= vec3f(0.04045));
}
fn encode(x: vec3f) -> vec3f {
    let high = 1.055 * pow(max(x, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055;
    return select(high, x * 12.92, x <= vec3f(0.0031308));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(output)) { return; }
    let pixel = vec3f(vec2f(id.xy) + 0.5, 1.0);
    let uv = vec2f(dot(p.to_photo_x.xyz, pixel), dot(p.to_photo_y.xyz, pixel));
    let outside = any(pixel.xy < p.area.xy) || any(pixel.xy > p.area.zw);
    if outside || any(uv < vec2f(-1e-4)) || any(uv > vec2f(1.0001)) {
        textureStore(output, id.xy, vec4f(0.0));
        return;
    }
    let c = textureSampleLevel(photo, smooth_sampler, uv, 0.0).rgb;
    textureStore(output, id.xy, vec4f(encode(p.srgb_to_display * decode(c)), 1.0));
}
