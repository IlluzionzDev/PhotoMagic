// Finds which part of the sensor each output pixel shows, and samples it. Crop,
// straightening, perspective and the lens are all handled in this one step, so
// the photo is only ever resampled once.

struct Params {
    matrix: mat3x3f,    // output pixel to a place on the sensor, before the lens;
                        // centred, with half the diagonal as the unit
    to_uv_x: vec4f,     // from there to texture coordinates
    to_uv_y: vec4f,
    luma: vec4f,        // camera colour to luminance
    level: f32,         // which mip level to read
    sharp: u32,         // 1 = careful resampling, for full resolution
    lens: u32,          // 1 = there is a lens to correct
    reach: f32,         // the distance of the last lens entry
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> lens: array<vec4f, 256>;
@group(0) @binding(2) var photo: texture_2d<f32>;
@group(0) @binding(3) var analysis: texture_2d<f32>;
@group(0) @binding(4) var haze: texture_2d<f32>;
@group(0) @binding(5) var smooth_sampler: sampler;
// Colour, and how clipped it is. Alpha is -1 outside the photo.
@group(0) @binding(6) var output: texture_storage_2d<rgba16float, write>;
// Wide base, narrow base (both log brightness) and haze.
@group(0) @binding(7) var local: texture_storage_2d<rgba16float, write>;
// Colours to borrow where the sensor was full, and how far to trust them.
@group(0) @binding(8) var spill: texture_2d<f32>;

// Catmull-Rom interpolation (as nine bilinear reads). Bilinear alone would
// soften the picture.
fn sample_sharp(uv: vec2f) -> vec4f {
    let size = vec2f(textureDimensions(photo));
    let at = uv * size;
    let middle = floor(at - 0.5) + 0.5;
    let f = at - middle;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let x = array(middle.x - 1.0, middle.x + w2.x / w12.x, middle.x + 2.0);
    let y = array(middle.y - 1.0, middle.y + w2.y / w12.y, middle.y + 2.0);
    let wx = array(w0.x, w12.x, w3.x);
    let wy = array(w0.y, w12.y, w3.y);
    var sum = vec4f(0.0);
    for (var j = 0; j < 3; j++) {
        for (var i = 0; i < 3; i++) {
            let point = vec2f(x[i], y[j]) / size;
            sum += textureSampleLevel(photo, smooth_sampler, point, 0.0) * wx[i] * wy[j];
        }
    }
    return sum;
}

fn sample(uv: vec2f) -> vec4f {
    if p.sharp == 1u { return sample_sharp(uv); }
    return textureSampleLevel(photo, smooth_sampler, uv, p.level);
}

fn to_uv(place: vec2f) -> vec2f {
    let at = vec3f(place, 1.0);
    return vec2f(dot(p.to_uv_x.xyz, at), dot(p.to_uv_y.xyz, at));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(output)) { return; }
    let h = p.matrix * vec3f(vec2f(id.xy) + 0.5, 1.0);
    let place = h.xy / max(h.z, 1e-3);

    var bend = vec4f(1.0);
    if p.lens == 1u {
        let at = min(length(place) / p.reach, 1.0) * 255.0;
        let i = min(u32(at), 254u);
        bend = mix(lens[i], lens[i + 1u], at - f32(i));
    }
    let uv = to_uv(place * bend.y);
    var texel = sample(uv);
    if p.lens == 1u && (bend.x != bend.y || bend.z != bend.y) {
        texel.r = sample(to_uv(place * bend.x)).r;
        texel.b = sample(to_uv(place * bend.z)).b;
    }
    // A blown-out spot takes its colour from what is around it. Whatever cannot
    // be trusted stays marked as clipped, and becomes white later on.
    let clipped = clamp(texel.a, 0.0, 1.0);
    let near = textureSampleLevel(spill, smooth_sampler, uv, 0.0);
    let peak = max(texel.r, max(texel.g, texel.b));
    let known = mix(texel.rgb, peak * near.rgb, clipped * near.a);
    // Sharp resampling can dip slightly below zero next to bright edges.
    let camera = max(known, vec3f(-0.002)) * bend.w;

    let brightness = log2(max(dot(camera, p.luma.xyz), 1.0 / 16384.0));
    let lift = log2(bend.w);
    let fit = textureSampleLevel(analysis, smooth_sampler, uv, 0.0);
    let hazy = textureSampleLevel(haze, smooth_sampler, uv, 0.0);
    let before = brightness - lift;
    textureStore(local, id.xy, vec4f(
        fit.x * before + fit.y + lift,
        fit.z * before + fit.w + lift,
        clamp(hazy.x * before + hazy.y, 0.0, 1.0),
        0.0));

    // A little slack keeps rounding from leaving holes along the edges.
    let slack = 1e-4;
    let outside = h.z <= 0.0 || any(uv < vec2f(-slack)) || any(uv > vec2f(1.0 + slack));
    textureStore(output, id.xy, vec4f(camera, select(clipped * (1.0 - near.a), -1.0, outside)));
}
