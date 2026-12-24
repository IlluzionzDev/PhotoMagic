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

// One adjustment of four masks, by how much each of them covers the pixel.
// Skipping what no mask uses saves reading it.
fn one(layer: u32, at: u32, cover: vec4f) -> f32 {
    if (locals.used & (1u << at)) == 0u { return 0.0; }
    return dot(locals.masks[layer][at], cover);
}

fn four(layer: u32, at: u32, cover: vec4f) -> vec4f {
    if (locals.used & (15u << at)) == 0u { return vec4f(0.0); }
    return vec4f(one(layer, at, cover), one(layer, at + 1u, cover),
        one(layer, at + 2u, cover), one(layer, at + 3u, cover));
}

fn local_at(id: vec2u) -> Local {
    var sum = Local();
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
