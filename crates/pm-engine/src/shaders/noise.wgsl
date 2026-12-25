// Noise reduction and Texture. Both work on the same thing: the picture split
// into layers of finer and coarser detail (an edge-avoiding "à trous" wavelet
// transform, after Dammertz and others, 2010).
//
// Noise lives in small steps within a layer, so those are shrunk. Texture turns
// the middle layers up or down. Colour is square-rooted first, which makes noise
// about equally strong in dark and bright places.
//
// Only the changes to each layer are added up, and laid over the original by the
// tone stage. That keeps every detail that nothing was done to, and allows the
// coarser layers to be worked out at half size, where they are four times quicker.
//
// Texture is added up separately, as if the slider were all the way up or down.
// Moving it then repeats nothing here, and masks can each have their own.

@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var output: texture_storage_2d<rgba16float, write>;

// The pixels to work out. The others already hold what they should.
struct Region {
    start: vec2u,
    end: vec2u,
    keep: vec4u,        // only noise reduction has a use for this
}
@group(0) @binding(30) var<uniform> region: Region;

fn read(at: vec2i) -> vec3f {
    let c = textureLoad(source, at, 0).rgb;
    if n.raw == 1u { return to_roots(c); }
    return c;
}

@compute @workgroup_size(8, 8)
fn layer(@builtin(global_invocation_id) id: vec3u) {
    let px = id.xy + region.start;
    if any(px >= region.end) { return; }
    // The textures can be larger than what is drawn.
    let is_half = n.start > 0u;
    let extent = select(n.extent, n.half_extent, is_half);
    let last = vec2i(extent) - 1;
    let here = read(vec2i(px));
    var sum = here * 4.0;
    var weight = 4.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            if x == 0 && y == 0 { continue; }
            let there = read(clamp(vec2i(px) + vec2i(x, y) * n.spacing, vec2i(0), last));
            let step = there - here;
            // Colour edges count too, but less: they are far noisier.
            let far = (step.x * step.x + 0.25 * (step.y * step.y + step.z * step.z)) * n.shrink.w;
            let w = f32((2 - abs(x)) * (2 - abs(y))) * exp2(-far);
            sum += there * w;
            weight += w;
        }
    }
    let smoothed = sum / weight;
    let detail = here - smoothed;
    // Removes what is below the limit and hardly touches what is well above.
    var shrink = n.shrink.xyz;
    if (n.masked & 2u) != 0u {
        var at = vec2i(px);
        if is_half { at = at * 2 - vec2i(n.phase); }
        at = clamp(at, vec2i(0), vec2i(min(n.extent, textureDimensions(covers))) - 1);
        shrink.x = 5.0 * pow(clamp(n.gain.y + local_noise(vec2u(at)), 0.0, 1.0), 0.8) * n.gain.z;
    }
    let limit = n.noise.xyz * shrink;
    let size = max(abs(detail), vec3f(1e-6));
    let kept = detail * max(vec3f(1.0) - (limit * limit) / (size * size), vec3f(0.0));
    // Strengthening noise would defeat the purpose, so weak detail gets less.
    let strong = kept.x * kept.x;
    let noisy = n.noise.x * n.noise.x * 6.0;
    let texture = kept.x * n.noise.w * vec2f(1.3 * strong / (strong + noisy + 1e-9), -0.9);

    textureStore(output, px, vec4f(smoothed, 1.0));
    // Around what has changed, layers are only worked out for the coarser ones to
    // read. What was added up there before still holds.
    if any(px < region.keep.xy) || any(px >= region.keep.zw) { return; }
    let i = n.start + px.y * n.width + px.x;
    var total = Change(kept - detail, texture);
    if n.first == 0u {
        let before = change(i);
        total.noise += before.noise;
        total.texture += before.texture;
    }
    changes[i * 3u] = pack2x16float(total.noise.xy);
    changes[i * 3u + 1u] = pack2x16float(vec2f(total.noise.z, total.texture.x));
    changes[i * 3u + 2u] = pack2x16float(vec2f(total.texture.y, 0.0));
}

// Averages blocks of four pixels.
@compute @workgroup_size(8, 8)
fn halve(@builtin(global_invocation_id) id: vec3u) {
    let px = id.xy + region.start;
    if any(px >= region.end) { return; }
    let last = vec2i(n.extent) - 1;
    let at = vec2i(px) * 2 - vec2i(n.phase);
    let sum = textureLoad(source, clamp(at, vec2i(0), last), 0)
        + textureLoad(source, clamp(at + vec2i(1, 0), vec2i(0), last), 0)
        + textureLoad(source, clamp(at + vec2i(0, 1), vec2i(0), last), 0)
        + textureLoad(source, clamp(at + vec2i(1, 1), vec2i(0), last), 0);
    textureStore(output, px, sum / 4.0);
}
