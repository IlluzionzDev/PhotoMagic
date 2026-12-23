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
    count: vec4u,
    masks: array<Local, 32>,
}

@group(0) @binding(20) var<uniform> locals: Locals;
@group(0) @binding(21) var covers: texture_2d_array<f32>;

fn local_at(id: vec2u) -> Local {
    var sum = Local();
    for (var layer = 0u; layer * 4u < locals.count.x; layer++) {
        let cover = textureLoad(covers, id, layer, 0);
        for (var i = 0u; i < 4u && layer * 4u + i < locals.count.x; i++) {
            let mask = locals.masks[layer * 4u + i];
            sum.light += mask.light * cover[i];
            sum.ends += mask.ends * cover[i];
            sum.colour += mask.colour * cover[i];
            sum.balance += mask.balance * cover[i];
            sum.tint += mask.tint * cover[i];
        }
    }
    return sum;
}

fn cover_of(mask: u32, id: vec2u) -> f32 {
    return textureLoad(covers, id, mask / 4u, 0)[mask % 4u];
}
