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

fn read(at: vec2i) -> vec3f {
    let c = textureLoad(source, at, 0).rgb;
    if n.raw == 1u { return to_roots(c); }
    return c;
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
            let there = read(clamp(vec2i(id.xy) + vec2i(x, y) * n.spacing, vec2i(0), last));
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
        let at = min(id.xy * select(1u, 2u, n.start > 0u), textureDimensions(covers) - 1u);
        shrink.x = 5.0 * pow(clamp(n.gain.y + local_noise(at), 0.0, 1.0), 0.8) * n.gain.z;
    }
    let limit = n.noise.xyz * shrink;
    let size = max(abs(detail), vec3f(1e-6));
    let kept = detail * max(vec3f(1.0) - (limit * limit) / (size * size), vec3f(0.0));
    // Strengthening noise would defeat the purpose, so weak detail gets less.
    let strong = kept.x * kept.x;
    let noisy = n.noise.x * n.noise.x * 6.0;
    let texture = kept.x * n.noise.w * vec2f(1.3 * strong / (strong + noisy + 1e-9), -0.9);

    let i = n.start + id.y * n.width + id.x;
    var total = Change(kept - detail, texture);
    if n.first == 0u {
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
