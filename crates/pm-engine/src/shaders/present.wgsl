// Final pass: the photo, with the interface blended on top.

struct Params {
    ui_to_display: mat3x3f,
    photo_rect: vec4f,       // x, y, width, height in window pixels
    surround: vec4f,
    warnings: vec4f,         // mark clipped highlights, mark clipped shadows, only show 1 or 2
    strip_rect: vec4f,       // the row of small pictures, or nothing
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var photo: texture_2d<f32>;
@group(0) @binding(2) var ui: texture_2d<f32>;
@group(0) @binding(3) var strip: texture_2d<f32>;

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

fn decode(x: vec3f) -> vec3f {
    return select(pow((x + 0.055) / 1.055, vec3f(2.4)), x / 12.92, x <= vec3f(0.04045));
}
fn encode(x: vec3f) -> vec3f {
    let high = 1.055 * pow(max(x, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055;
    return select(high, x * 12.92, x <= vec3f(0.0031308));
}

@fragment
fn fragment(@builtin(position) at: vec4f) -> @location(0) vec4f {
    var colour = p.surround.rgb;
    let local = at.xy - p.photo_rect.xy;
    if all(local >= vec2f(0.0)) && all(local < p.photo_rect.zw) {
        let c = textureLoad(photo, vec2u(local), 0);
        colour = mix(colour, c.rgb, c.a);
        if c.a > 0.0 && p.warnings.z == 1.0 {
            colour = select(vec3f(0.0), vec3f(1.0), c.rgb >= vec3f(0.999));
        } else if c.a > 0.0 && p.warnings.z == 2.0 {
            colour = select(vec3f(1.0), vec3f(0.0), c.rgb <= vec3f(0.002));
        } else if c.a > 0.0 {
            if p.warnings.x > 0.0 && any(c.rgb >= vec3f(0.999)) { colour = vec3f(0.95, 0.15, 0.12); }
            if p.warnings.y > 0.0 && all(c.rgb <= vec3f(0.002)) { colour = vec3f(0.15, 0.35, 1.0); }
        }
    }
    let along = at.xy - p.strip_rect.xy;
    if all(along >= vec2f(0.0)) && all(along < p.strip_rect.zw) {
        let c = textureLoad(strip, vec2u(along), 0);
        colour = mix(colour, c.rgb, c.a);
    }
    // The interface is sRGB with premultiplied alpha.
    let over = textureLoad(ui, vec2u(at.xy), 0);
    if over.a > 0.0 {
        let straight = clamp(over.rgb / over.a, vec3f(0.0), vec3f(1.0));
        let converted = encode(p.ui_to_display * decode(straight));
        colour = mix(colour, converted, over.a);
    }
    return vec4f(colour, 1.0);
}
