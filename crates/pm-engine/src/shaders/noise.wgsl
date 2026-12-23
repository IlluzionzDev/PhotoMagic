// Noise reduction and Texture. Both work on the same thing: the picture split
// into layers of finer and coarser detail (an edge-avoiding "à trous" wavelet
// transform, after Dammertz and others, 2010).
//
// Noise lives in small steps within a layer, so those are shrunk. Texture turns
// the middle layers up or down. Colour is square-rooted first, which makes noise
// about equally strong in dark and bright places.
//
// Only the changes to each layer are added up, and laid over the original at the
// end. That keeps every detail that nothing was done to, and allows the coarser
// layers to be worked out at half size, where they are four times quicker.
//
// Texture is added up separately, as if the slider were all the way up or down.
// Moving it then only repeats the end, and masks can each have their own.

struct Params {
    offset: vec4f,      // per channel, added before the square root
    noise: vec4f,       // deviation of brightness, red-green and blue-green here;
                        // w = how much of this layer is texture
    shrink: vec4f,      // how many deviations to remove from each; w = edge width
    gain: vec4f,        // the sliders for texture and noise, then how much of the
                        // noise in this layer to remove
    spacing: i32,       // pixels between samples
    first: u32,         // 1 = nothing has been added up yet
    raw: u32,           // 1 = the source still has to be encoded
    halves: u32,        // 1 = some layers were worked out at half size
    width: u32,         // of the rows in `changes`
    start: u32,         // where they begin
    half_width: u32,    // the same for the half-size part
    half_start: u32,
    masked: u32,        // 1 = masks change texture, 2 = masks change noise
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var output: texture_storage_2d<rgba16float, write>;
// Three words of two half floats for each pixel: full size first, then half size.
@group(0) @binding(3) var<storage, read_write> changes: array<u32>;

fn encode(rgb: vec3f) -> vec3f {
    let c = sqrt(max(rgb + p.offset.rgb, vec3f(0.0)));
    return vec3f(dot(c, vec3f(0.25, 0.5, 0.25)), c.r - c.g, c.b - c.g);
}

fn read(at: vec2i) -> vec3f {
    let c = textureLoad(source, at, 0).rgb;
    if p.raw == 1u { return encode(c); }
    return c;
}

struct Change {
    noise: vec3f,
    texture: vec2f,     // with the slider all the way up, and all the way down
}

fn change(i: u32) -> Change {
    let a = unpack2x16float(changes[i * 3u]);
    let b = unpack2x16float(changes[i * 3u + 1u]);
    return Change(vec3f(a, b.x), vec2f(b.y, unpack2x16float(changes[i * 3u + 2u]).x));
}

@compute @workgroup_size(8, 8)
fn layer(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(output)) { return; }
    let last = vec2i(textureDimensions(source)) - 1;
    let here = read(vec2i(id.xy));
    var sum = here * 4.0;
    var weight = 4.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            if x == 0 && y == 0 { continue; }
            let there = read(clamp(vec2i(id.xy) + vec2i(x, y) * p.spacing, vec2i(0), last));
            let step = there - here;
            // Colour edges count too, but less: they are far noisier.
            let far = (step.x * step.x + 0.25 * (step.y * step.y + step.z * step.z)) * p.shrink.w;
            let w = f32((2 - abs(x)) * (2 - abs(y))) * exp2(-far);
            sum += there * w;
            weight += w;
        }
    }
    let smoothed = sum / weight;
    let detail = here - smoothed;
    // Removes what is below the limit and hardly touches what is well above.
    var shrink = p.shrink.xyz;
    if (p.masked & 2u) != 0u {
        let at = min(id.xy * select(1u, 2u, p.start > 0u), textureDimensions(covers) - 1u);
        shrink.x = 5.0 * pow(clamp(p.gain.y + local_detail(at).y, 0.0, 1.0), 0.8) * p.gain.z;
    }
    let limit = p.noise.xyz * shrink;
    let size = max(abs(detail), vec3f(1e-6));
    let kept = detail * max(vec3f(1.0) - (limit * limit) / (size * size), vec3f(0.0));
    // Strengthening noise would defeat the purpose, so weak detail gets less.
    let strong = kept.x * kept.x;
    let noisy = p.noise.x * p.noise.x * 6.0;
    let texture = kept.x * p.noise.w * vec2f(1.3 * strong / (strong + noisy + 1e-9), -0.9);

    let i = p.start + id.y * p.width + id.x;
    var total = Change(kept - detail, texture);
    if p.first == 0u {
        let before = change(i);
        total.noise += before.noise;
        total.texture += before.texture;
    }
    changes[i * 3u] = pack2x16float(total.noise.xy);
    changes[i * 3u + 1u] = pack2x16float(vec2f(total.noise.z, total.texture.x));
    changes[i * 3u + 2u] = pack2x16float(vec2f(total.texture.y, 0.0));
    textureStore(output, id.xy, vec4f(smoothed, 1.0));
}

// Averages blocks of four pixels.
@compute @workgroup_size(8, 8)
fn halve(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(output)) { return; }
    let last = vec2i(textureDimensions(source)) - 1;
    let at = vec2i(id.xy) * 2;
    let sum = textureLoad(source, min(at, last), 0)
        + textureLoad(source, min(at + vec2i(1, 0), last), 0)
        + textureLoad(source, min(at + vec2i(0, 1), last), 0)
        + textureLoad(source, min(at + vec2i(1, 1), last), 0);
    textureStore(output, id.xy, sum / 4.0);
}

fn between(a: Change, b: Change, t: f32) -> Change {
    return Change(mix(a.noise, b.noise, t), mix(a.texture, b.texture, t));
}

@compute @workgroup_size(8, 8)
fn finish(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(output);
    if any(id.xy >= size) { return; }
    let texel = textureLoad(source, id.xy, 0);
    var texture = p.gain.x;
    if (p.masked & 1u) != 0u { texture = clamp(texture + local_detail(id.xy).x, -1.0, 1.5); }
    let push = max(vec2f(texture, -texture), vec2f(0.0));
    let fine = change(id.y * size.x + id.x);
    var c = encode(texel.rgb) + fine.noise;
    c.x += dot(fine.texture, push);
    if p.halves == 1u {
        // Blended smoothly between the four nearest.
        let last = vec2i((size + 1u) / 2u) - 1;
        let at = (vec2f(id.xy) + 0.5) / 2.0 - 0.5;
        let f = fract(at);
        let a = vec2u(clamp(vec2i(floor(at)), vec2i(0), last));
        let b = vec2u(clamp(vec2i(floor(at)) + 1, vec2i(0), last));
        let top = p.half_start + a.y * p.half_width;
        let bottom = p.half_start + b.y * p.half_width;
        let coarse = between(between(change(top + a.x), change(top + b.x), f.x),
            between(change(bottom + a.x), change(bottom + b.x), f.x), f.y);
        c += coarse.noise;
        c.x += dot(coarse.texture, push);
    }
    let green = c.x - 0.25 * (c.y + c.z);
    let root = max(vec3f(green + c.y, green, green + c.z), vec3f(0.0));
    textureStore(output, id.xy, vec4f(root * root - p.offset.rgb, texel.a));
}
