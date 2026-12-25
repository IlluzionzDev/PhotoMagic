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
//
// A layer leaves no more than the next one reads. The last one at full size
// halves what it leaves, four pixels at a time, and never stores it at full
// size; the last one of all stores nothing but its changes.

@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var output: texture_storage_2d<rgba16float, write>;

// The pixels to work out. The others already hold what they should.
struct Region {
    start: vec2u,
    end: vec2u,
    keep: vec4u,        // only noise reduction has a use for this
    blocks: vec4u,      // the blocks of four to halve along with the last layer
}
@group(0) @binding(30) var<uniform> region: Region;

fn read(at: vec2i) -> vec3f {
    let c = textureLoad(source, at, 0).rgb;
    if n.raw == 1u { return to_roots(c); }
    return c;
}

struct Sum { sum: vec3f, weight: f32 }

// Adds a pixel from nearby to an average: it counts for less the more it
// differs from the one in the middle.
fn and(so_far: Sum, here: vec3f, there: vec3f, share: f32) -> Sum {
    let step = there - here;
    // Colour edges count too, but less: they are far noisier.
    let far = (step.x * step.x + 0.25 * (step.y * step.y + step.z * step.z)) * n.shrink.w;
    let w = share * exp2(-far);
    return Sum(so_far.sum + there * w, so_far.weight + w);
}

// A pixel of this layer, smoothed. Each of the eight around it is written out:
// as a loop this takes nearly twice as long, since graphics cards go through a
// loop one step at a time.
fn smoothed_at(px: vec2i, here: vec3f, last: vec2i) -> vec3f {
    let s = n.spacing;
    let none = vec2i(0);
    var all = Sum(here * 4.0, 4.0);
    all = and(all, here, read(clamp(px + vec2i(-s, -s), none, last)), 1.0);
    all = and(all, here, read(clamp(px + vec2i(0, -s), none, last)), 2.0);
    all = and(all, here, read(clamp(px + vec2i(s, -s), none, last)), 1.0);
    all = and(all, here, read(clamp(px + vec2i(-s, 0), none, last)), 2.0);
    all = and(all, here, read(clamp(px + vec2i(s, 0), none, last)), 2.0);
    all = and(all, here, read(clamp(px + vec2i(-s, s), none, last)), 1.0);
    all = and(all, here, read(clamp(px + vec2i(0, s), none, last)), 2.0);
    all = and(all, here, read(clamp(px + vec2i(s, s), none, last)), 1.0);
    return all.sum / all.weight;
}

// How many deviations a layer removes. Where masks change noise reduction, they
// say how much it is for brightness.
fn limits(shrink: vec4f, gain: vec4f, masked: f32) -> vec3f {
    if (n.masked & 2u) == 0u { return shrink.xyz; }
    return vec3f(5.0 * pow(clamp(gain.y + masked, 0.0, 1.0), 0.8) * gain.z, shrink.yz);
}

// What the masks add to noise reduction at a pixel of this layer.
fn masked_at(px: vec2i, is_half: bool) -> f32 {
    if (n.masked & 2u) == 0u { return 0.0; }
    var at = px;
    if is_half { at = at * 2 - vec2i(n.phase); }
    at = clamp(at, vec2i(0), vec2i(min(n.extent, textureDimensions(covers))) - 1);
    return local_noise(vec2u(at));
}

// What a layer does to the detail it holds: `noise` is how strong noise is in
// it, and how much of it is texture.
fn change_of(detail: vec3f, noise: vec4f, shrink: vec3f) -> Change {
    // Removes what is below the limit and hardly touches what is well above.
    let limit = noise.xyz * shrink;
    let size = max(abs(detail), vec3f(1e-6));
    let kept = detail * max(vec3f(1.0) - (limit * limit) / (size * size), vec3f(0.0));
    // Strengthening noise would defeat the purpose, so weak detail gets less.
    let strong = kept.x * kept.x;
    let noisy = noise.x * noise.x * 6.0;
    let texture = kept.x * noise.w * vec2f(1.3 * strong / (strong + noisy + 1e-9), -0.9);
    return Change(kept - detail, texture);
}

// Stores the changes to a pixel, on top of what earlier layers added up if
// there were any.
fn keep(i: u32, changed: Change, adds: bool) {
    var all = changed;
    if adds {
        let so_far = change(i);
        all.noise += so_far.noise;
        all.texture += so_far.texture;
    }
    changes[i] = pack2x16float(all.noise.yz);
    if n.planes > 1u {
        changes[plane() + i] = pack2x16float(vec2f(all.noise.x, all.texture.x));
    }
    if n.planes > 2u {
        changes[2u * plane() + i] = pack2x16float(vec2f(all.texture.y, 0.0));
    }
}

// A layer by itself.
@compute @workgroup_size(8, 8)
fn layer(@builtin(global_invocation_id) id: vec3u) {
    let px = id.xy + region.start;
    if any(px >= region.end) { return; }
    // The textures can be larger than what is drawn.
    let is_half = n.start > 0u;
    let last = vec2i(select(n.extent, n.half_extent, is_half)) - 1;
    let here = read(vec2i(px));
    let smoothed = smoothed_at(vec2i(px), here, last);
    if n.last == 0u { textureStore(output, px, vec4f(smoothed, 1.0)); }
    // Around what has changed, layers are only worked out for the coarser ones to
    // read. What was added up there before still holds.
    if any(px < region.keep.xy) || any(px >= region.keep.zw) { return; }
    let shrink = limits(n.shrink, n.gain, masked_at(vec2i(px), is_half));
    keep(n.start + px.y * n.width + px.x, change_of(here - smoothed, n.noise, shrink), n.first == 0u);
}

// One pixel of a block of four: its changes are stored, and what the layer
// leaves of it is returned.
fn one_of_four(px: vec2i, last: vec2i) -> vec3f {
    // A block can begin before the picture or end after it.
    let at = clamp(px, vec2i(0), last);
    let here = read(at);
    let smoothed = smoothed_at(at, here, last);
    if all(px >= vec2i(region.keep.xy)) && all(px < vec2i(region.keep.zw)) {
        let shrink = limits(n.shrink, n.gain, masked_at(px, false));
        let i = u32(px.y) * n.width + u32(px.x);
        keep(i, change_of(here - smoothed, n.noise, shrink), n.first == 0u);
    }
    return smoothed;
}

// The last layer at full size, a block of four pixels at a time: what it leaves
// is only read at half size, so that is how it is stored.
@compute @workgroup_size(8, 8)
fn halved(@builtin(global_invocation_id) id: vec3u) {
    let last = vec2i(n.extent) - 1;
    // Which four are halved together keeps to the picture.
    let begin = vec2i(region.start);
    let corner = begin - ((begin + vec2i(n.phase)) & vec2i(1)) + vec2i(id.xy) * 2;
    if any(corner >= vec2i(region.end)) { return; }
    let four = one_of_four(corner, last) + one_of_four(corner + vec2i(1, 0), last)
        + one_of_four(corner + vec2i(0, 1), last) + one_of_four(corner + vec2i(1, 1), last);
    let block = vec2u(corner + vec2i(n.phase)) / 2u;
    if all(block >= region.blocks.xy) && all(block < region.blocks.zw) {
        textureStore(output, block, vec4f(four / 4.0, 1.0));
    }
}
