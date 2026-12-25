// What noise reduction and Texture do to each pixel. Worked out in `noise.wgsl`,
// and laid over the picture at the start of `tone.wgsl`.

struct Layers {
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
    width: u32,         // of the rows in `changes`; 0 = there are none
    start: u32,         // where they begin
    half_width: u32,    // the same for the half-size part
    half_start: u32,
    masked: u32,        // 1 = masks change texture, 2 = masks change noise
    planes: u32,        // how much of `changes` is in use: see there
    // Blocks of four pixels are halved together. Which four keeps to the picture,
    // not to the part of it that is being drawn: 1 = the first block starts one
    // pixel before the first pixel.
    phase: vec2u,
    extent: vec2u,      // pixels at full size, and at half size
    half_extent: vec2u,
    last: u32,          // 1 = no layer reads what this one leaves
}

@group(0) @binding(10) var<uniform> n: Layers;
// Words of two half floats, one for each pixel at full size and then at half
// size. That is the change in colour. With more than one plane the same follows
// for brightness, with texture turned up beside it, and with three once more for
// texture turned down. Most photos only have their colour noise removed, and
// what is not there is neither written nor read.
@group(0) @binding(11) var<storage, read_write> changes: array<u32>;

// How many words a plane has.
fn plane() -> u32 {
    return n.half_start + n.half_extent.x * n.half_extent.y;
}

fn to_roots(rgb: vec3f) -> vec3f {
    let c = sqrt(max(rgb + n.offset.rgb, vec3f(0.0)));
    return vec3f(dot(c, vec3f(0.25, 0.5, 0.25)), c.r - c.g, c.b - c.g);
}

struct Change {
    noise: vec3f,
    texture: vec2f,     // with the slider all the way up, and all the way down
}

fn change(i: u32) -> Change {
    var all = Change(vec3f(0.0, unpack2x16float(changes[i])), vec2f(0.0));
    if n.planes > 1u {
        let light = unpack2x16float(changes[plane() + i]);
        all.noise.x = light.x;
        all.texture.x = light.y;
    }
    if n.planes > 2u {
        all.texture.y = unpack2x16float(changes[2u * plane() + i]).x;
    }
    return all;
}

fn between(a: Change, b: Change, t: f32) -> Change {
    return Change(mix(a.noise, b.noise, t), mix(a.texture, b.texture, t));
}

// `more` is the texture that masks add.
fn with_changes(rgb: vec3f, id: vec2u, more: f32) -> vec3f {
    let texture = clamp(n.gain.x + more, -1.0, 1.5);
    let push = max(vec2f(texture, -texture), vec2f(0.0));
    let fine = change(id.y * n.extent.x + id.x);
    var c = to_roots(rgb) + fine.noise;
    c.x += dot(fine.texture, push);
    if n.halves == 1u {
        // Blended smoothly between the four nearest.
        let last = vec2i(n.half_extent) - 1;
        let at = (vec2f(id + n.phase) + 0.5) / 2.0 - 0.5;
        let f = fract(at);
        let a = vec2u(clamp(vec2i(floor(at)), vec2i(0), last));
        let b = vec2u(clamp(vec2i(floor(at)) + 1, vec2i(0), last));
        let top = n.half_start + a.y * n.half_width;
        let bottom = n.half_start + b.y * n.half_width;
        let coarse = between(between(change(top + a.x), change(top + b.x), f.x),
            between(change(bottom + a.x), change(bottom + b.x), f.x), f.y);
        c += coarse.noise;
        c.x += dot(coarse.texture, push);
    }
    let green = c.x - 0.25 * (c.y + c.z);
    let root = max(vec3f(green + c.y, green, green + c.z), vec3f(0.0));
    return root * root - n.offset.rgb;
}
