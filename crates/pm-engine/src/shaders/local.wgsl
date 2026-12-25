// The adjustments of all masks, added up for one pixel. Shared by every stage
// that masks can change.

struct Local {
    light: vec4f,       // exposure (stops), contrast, highlights, shadows
    ends: vec4f,        // whites, blacks, clarity, dehaze
    colour: vec4f,      // saturation, hue in radians, texture, noise
    balance: vec4f,     // white balance gains in stops, sharpness
    tint: vec4f,        // a colour laid over it, as gains in stops
}

struct Locals {
    layers: u32,
    used: u32,          // one bit for each adjustment that any mask makes
    pad: vec2u,
    // For every four masks: their values for each adjustment, in the order above.
    masks: array<array<vec4f, 20>, 8>,
}

@group(0) @binding(20) var<uniform> locals: Locals;
@group(0) @binding(21) var covers: texture_2d_array<f32>;

// The step that sets tone is also built for the masks of one edit: for how many
// layers of them there are, and which adjustments any of them makes. A graphics
// card works through a loop one step at a time, and works out every adjustment
// before it looks whether one is in use. Knowing both beforehand, it does
// neither. `FITTED` is false in the step that suits any masks.
override FITTED: bool = false;
override LAYERS: u32 = 0u;
override USED: u32 = 0u;

// Which adjustments any mask makes: one bit for each.
fn used() -> u32 {
    if FITTED { return USED; }
    return locals.used;
}

// One adjustment of four masks, by how much each of them covers the pixel.
// Skipping what no mask uses saves reading it.
fn one(layer: u32, at: u32, cover: vec4f) -> f32 {
    if (used() & (1u << at)) == 0u { return 0.0; }
    return dot(locals.masks[layer][at], cover);
}

fn four(layer: u32, at: u32, cover: vec4f) -> vec4f {
    if (used() & (15u << at)) == 0u { return vec4f(0.0); }
    return vec4f(one(layer, at, cover), one(layer, at + 1u, cover),
        one(layer, at + 2u, cover), one(layer, at + 3u, cover));
}

// What the four masks of one layer add.
fn layer_at(id: vec2u, layer: u32) -> Local {
    let cover = textureLoad(covers, id, layer, 0);
    return Local(four(layer, 0u, cover), four(layer, 4u, cover), four(layer, 8u, cover),
        four(layer, 12u, cover), four(layer, 16u, cover));
}

fn both(a: Local, b: Local) -> Local {
    return Local(a.light + b.light, a.ends + b.ends, a.colour + b.colour,
        a.balance + b.balance, a.tint + b.tint);
}

fn local_at(id: vec2u) -> Local {
    var sum = Local();
    if FITTED {
        if LAYERS > 0u { sum = both(sum, layer_at(id, 0u)); }
        if LAYERS > 1u { sum = both(sum, layer_at(id, 1u)); }
        if LAYERS > 2u { sum = both(sum, layer_at(id, 2u)); }
        if LAYERS > 3u { sum = both(sum, layer_at(id, 3u)); }
        if LAYERS > 4u { sum = both(sum, layer_at(id, 4u)); }
        if LAYERS > 5u { sum = both(sum, layer_at(id, 5u)); }
        if LAYERS > 6u { sum = both(sum, layer_at(id, 6u)); }
        if LAYERS > 7u { sum = both(sum, layer_at(id, 7u)); }
        return sum;
    }
    for (var layer = 0u; layer < locals.layers; layer++) {
        let cover = textureLoad(covers, id, layer, 0);
        if all(cover == vec4f(0.0)) { continue; }
        sum.light += four(layer, 0u, cover);
        sum.ends += four(layer, 4u, cover);
        sum.colour += four(layer, 8u, cover);
        sum.balance += four(layer, 12u, cover);
        sum.tint += four(layer, 16u, cover);
    }
    return sum;
}

// Only noise reduction.
fn local_noise(id: vec2u) -> f32 {
    var sum = 0.0;
    for (var layer = 0u; layer < locals.layers; layer++) {
        sum += dot(locals.masks[layer][11], textureLoad(covers, id, layer, 0));
    }
    return sum;
}

fn cover_of(mask: u32, id: vec2u) -> f32 {
    return textureLoad(covers, id, mask / 4u, 0)[mask % 4u];
}
