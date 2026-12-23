// The adjustments of all masks, added up for one pixel. Shared by every stage
// that masks can change.

struct Local {
    light: vec4f,       // exposure (stops), contrast, highlights, shadows
    ends: vec4f,        // whites, blacks, clarity, dehaze
    colour: vec4f,      // saturation, hue in radians, texture, noise
    balance: vec4f,     // white balance gains in stops, sharpness
    tint: vec4f,        // a colour laid over it, as gains in stops
}

// Four masks at a time, one to a column. Multiplying by how much each of them
// covers a pixel then adds them up.
struct Four {
    light: mat4x4f,
    ends: mat4x4f,
    colour: mat4x4f,
    balance: mat4x4f,
    tint: mat4x4f,
}

struct Locals {
    layers: vec4u,
    masks: array<Four, 8>,
}

@group(0) @binding(20) var<uniform> locals: Locals;
@group(0) @binding(21) var covers: texture_2d_array<f32>;

fn local_at(id: vec2u) -> Local {
    var sum = Local();
    for (var layer = 0u; layer < locals.layers.x; layer++) {
        let cover = textureLoad(covers, id, layer, 0);
        if all(cover == vec4f(0.0)) { continue; }
        sum.light += locals.masks[layer].light * cover;
        sum.ends += locals.masks[layer].ends * cover;
        sum.colour += locals.masks[layer].colour * cover;
        sum.balance += locals.masks[layer].balance * cover;
        sum.tint += locals.masks[layer].tint * cover;
    }
    return sum;
}

// Only texture and noise reduction.
fn local_detail(id: vec2u) -> vec2f {
    var sum = vec4f(0.0);
    for (var layer = 0u; layer < locals.layers.x; layer++) {
        sum += locals.masks[layer].colour * textureLoad(covers, id, layer, 0);
    }
    return sum.zw;
}

// Only sharpness.
fn local_sharpness(id: vec2u) -> f32 {
    var sum = vec4f(0.0);
    for (var layer = 0u; layer < locals.layers.x; layer++) {
        sum += locals.masks[layer].balance * textureLoad(covers, id, layer, 0);
    }
    return sum.w;
}

fn cover_of(mask: u32, id: vec2u) -> f32 {
    return textureLoad(covers, id, mask / 4u, 0)[mask % 4u];
}
