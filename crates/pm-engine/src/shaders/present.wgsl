// Final pass: the photo, with the interface blended on top.

struct Params {
    ui_to_display: mat3x3f,
    photo_rect: vec4f,       // x, y, width, height in window pixels
    surround: vec4f,
    warnings: vec4f,         // mark clipped highlights, mark clipped shadows, only show 1 or 2
    strip_rect: vec4f,       // the row of small pictures, or nothing
    proof: vec4f,            // steps of the table or 0, mark what does not fit
    light: vec4f,            // the number for white, if the window takes light; the window's step
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var photo: texture_2d<f32>;
@group(0) @binding(2) var ui: texture_2d<f32>;
@group(0) @binding(3) var strip: texture_2d<f32>;
@group(0) @binding(4) var proof: texture_3d<f32>;
@group(0) @binding(5) var smooth_table: sampler;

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

// PCG hash (Jarzynski and Olano, 2020).
fn hash(v: vec3u) -> vec3u {
    var x = v * 1664525u + 1013904223u;
    x.x += x.y * x.z; x.y += x.z * x.x; x.z += x.x * x.y;
    x ^= x >> vec3u(16u);
    x.x += x.y * x.z; x.y += x.z * x.x; x.z += x.x * x.y;
    return x;
}

// A window counts in steps: 256 or 1024 from black to white. A photo that gets
// lighter more slowly than that would show a band for each step. Noise of half
// a step either way makes each pixel round up exactly as often as the light it
// should show lies above the step below it, so the eye sees what lies between,
// and no pixel is ever more than one step off. Light that is exactly one of the
// window's numbers is shown as that number. The noise stays where it is on the
// screen from one frame to the next.
fn stepped(colour: vec3f, at: vec2u) -> vec3f {
    let noise = vec3f(hash(vec3u(at, 1u))) / 4294967295.0 - 0.5;
    // Pure black and white stay pure, also where white is a rounding short of 1.
    let pure = (colour <= vec3f(0.0)) | (colour >= vec3f(1.0 - 0.64 * p.light.y));
    return colour + select(noise * p.light.y, vec3f(0.0), pure);
}

// The photo as it will look in a file or on paper.
fn proofed(rgb: vec3f) -> vec3f {
    if p.proof.x == 0.0 { return rgb; }
    let place = (clamp(rgb, vec3f(0.0), vec3f(1.0)) * (p.proof.x - 1.0) + 0.5) / p.proof.x;
    let found = textureSampleLevel(proof, smooth_table, place, 0.0);
    // Clearly different from the original, in tenths of a step in Lab.
    if p.proof.y > 0.0 && found.a > 0.4 { return vec3f(0.95, 0.2, 0.6); }
    return found.rgb;
}

@fragment
fn fragment(@builtin(position) at: vec4f) -> @location(0) vec4f {
    var colour = p.surround.rgb;
    let local = at.xy - p.photo_rect.xy;
    if all(local >= vec2f(0.0)) && all(local < p.photo_rect.zw) {
        let c = textureLoad(photo, vec2u(local), 0);
        colour = mix(colour, proofed(c.rgb), c.a);
        if c.a > 0.0 && p.light.y > 0.0 { colour = stepped(colour, vec2u(at.xy)); }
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
    if p.light.x > 0.0 { colour = decode(colour) * p.light.x; }
    return vec4f(colour, 1.0);
}
