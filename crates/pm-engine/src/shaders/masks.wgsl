// How much each mask covers each pixel: four masks to a layer, one byte each.
// Shapes are fixed to the photo as it was taken, so every pixel first finds out
// which part of the photo it shows.

struct Geometry {
    matrix: mat3x3f,
    to_uv_x: vec4f,
    to_uv_y: vec4f,
    luma: vec4f,
    level: f32,
    sharp: u32,
    lens: u32,
    reach: f32,
    blurred: u32,
    offset: vec2i,
    anchor: vec2i,
    extent: vec2u,
}

struct Params {
    camera_to_lms: mat3x3f,
    half: vec2f,        // half the photo's size, in half diagonals
    map: vec2f,         // the size of a brush map
    map_words: u32,
    layer: u32,         // which four masks these are
}

struct Mask { first: u32, count: u32, inverted: u32, pad: u32 }

struct Part {
    kind: u32,          // brush, linear, radial, luminance, colour, found, depth
    how: u32,           // add, subtract, intersect
    inverted: u32,
    extra: u32,         // which map, or how many colours
    a: vec4f,
    b: vec4f,
}

@group(0) @binding(0) var<uniform> g: Geometry;
@group(0) @binding(1) var<storage, read> lens: array<vec4f, 256>;
@group(0) @binding(2) var photo: texture_2d<f32>;
@group(0) @binding(3) var local: texture_2d<f32>;
@group(0) @binding(4) var<uniform> p: Params;
@group(0) @binding(5) var<uniform> masks: array<Mask, 4>;
@group(0) @binding(6) var<storage, read> parts: array<Part>;
@group(0) @binding(7) var<storage, read> samples: array<vec4f>;
@group(0) @binding(8) var<storage, read> maps: array<u32>;
@group(0) @binding(9) var covers: texture_storage_2d_array<rgba8unorm, write>;
@group(0) @binding(10) var found: texture_2d_array<f32>;
@group(0) @binding(11) var smoothly: sampler;

// The pixels to work out. The others already hold what they should.
struct Region {
    start: vec2u,
    end: vec2u,
    keep: vec4u,        // only noise reduction has a use for this
}
@group(0) @binding(30) var<uniform> region: Region;

const NOT_FOUND = 0xffffffffu;

// A map holds how the value at a place follows from its colour, so that it keeps
// to edges that are far too fine for the map itself.
fn find(which: u32, id: vec2i, place: vec2f) -> f32 {
    let at = clamp(place / p.half * 0.5 + 0.5, vec2f(0.0), vec2f(1.0));
    let map = textureSampleLevel(found, smoothly, at, which, 0.0);
    let colour = pow(max(textureLoad(photo, id, 0).rgb, vec3f(0.0)), vec3f(1.0 / 3.0));
    return clamp(dot(map.rgb, colour) + map.a, 0.0, 1.0);
}

fn map_texel(start: u32, at: vec2f) -> f32 {
    let c = vec2u(clamp(at, vec2f(0.0), p.map - 1.0));
    let pair = unpack2x16unorm(maps[start + (c.y * u32(p.map.x) + c.x) / 2u]);
    return pair[c.x & 1u];
}

fn brush(which: u32, place: vec2f) -> f32 {
    let at = (place / p.half * 0.5 + 0.5) * p.map - 0.5;
    if any(at < vec2f(-1.0)) || any(at > p.map) { return 0.0; }
    let start = which * p.map_words;
    let c = floor(at);
    let f = at - c;
    return mix(
        mix(map_texel(start, c), map_texel(start, c + vec2f(1.0, 0.0)), f.x),
        mix(map_texel(start, c + vec2f(0.0, 1.0)), map_texel(start, c + 1.0), f.x), f.y);
}

// Oklab lightness, and both colour axes relative to it, which exposure does not
// change.
fn colour_at(id: vec2i) -> vec3f {
    let last = vec2i(g.extent) - 1;
    let none = vec2i(0);
    var sum = vec3f(0.0);
    sum += textureLoad(photo, clamp(id + vec2i(-2, -2), none, last), 0).rgb * 1.0;
    sum += textureLoad(photo, clamp(id + vec2i(0, -2), none, last), 0).rgb * 2.0;
    sum += textureLoad(photo, clamp(id + vec2i(2, -2), none, last), 0).rgb * 1.0;
    sum += textureLoad(photo, clamp(id + vec2i(-2, 0), none, last), 0).rgb * 2.0;
    sum += textureLoad(photo, clamp(id, none, last), 0).rgb * 4.0;
    sum += textureLoad(photo, clamp(id + vec2i(2, 0), none, last), 0).rgb * 2.0;
    sum += textureLoad(photo, clamp(id + vec2i(-2, 2), none, last), 0).rgb * 1.0;
    sum += textureLoad(photo, clamp(id + vec2i(0, 2), none, last), 0).rgb * 2.0;
    sum += textureLoad(photo, clamp(id + vec2i(2, 2), none, last), 0).rgb * 1.0;
    let lms = p.camera_to_lms * (sum / 16.0);
    let c = sign(lms) * pow(abs(lms), vec3f(1.0 / 3.0));
    let lab = vec3f(
        dot(c, vec3f(0.2104542553, 0.7936177850, -0.0040720468)),
        dot(c, vec3f(1.9779984951, -2.4285922050, 0.4505937099)),
        dot(c, vec3f(0.0259040371, 0.7827717662, -0.8086757660)));
    return vec3f(lab.x, lab.yz / max(lab.x, 0.02));
}

fn covered(part: Part, id: vec2i, place: vec2f) -> f32 {
    switch part.kind {
        case 0u: { return brush(part.extra, place); }
        case 1u: {
            let along = part.a.zw - part.a.xy;
            let t = dot(place - part.a.xy, along) / max(dot(along, along), 1e-9);
            return 1.0 - smoothstep(0.0, 1.0, t);
        }
        case 2u: {
            let away = place - part.a.xy;
            let turned = vec2f(dot(away, part.b.xy), dot(away, vec2f(-part.b.y, part.b.x)));
            return 1.0 - smoothstep(part.b.z, 1.0, length(turned / part.a.zw));
        }
        case 3u: {
            // The smooth base ignores noise and still follows edges.
            let light = exp2(textureLoad(local, id, 0).y);
            let l = pow(clamp(light, 0.0, 1.0), 1.0 / 3.0);
            var v = 1.0;
            if part.a.x > 0.0 { v = smoothstep(part.a.x - part.b.x, part.a.x, l); }
            if part.a.y < 1.0 { v *= 1.0 - smoothstep(part.a.y, part.a.y + part.b.y, l); }
            return v;
        }
        case 5u: {
            if part.extra == NOT_FOUND { return 0.0; }
            return find(part.extra, id, place);
        }
        case 6u: {
            if part.extra == NOT_FOUND { return 0.0; }
            let far = find(part.extra, id, place);
            var v = 1.0;
            if part.a.x > 0.0 { v = smoothstep(part.a.x - part.a.z, part.a.x, far); }
            if part.a.y < 1.0 { v *= 1.0 - smoothstep(part.a.y, part.a.y + part.a.w, far); }
            return v;
        }
        default: {
            let c = colour_at(id);
            var v = 0.0;
            for (var i = 0u; i < part.extra; i++) {
                let off = (c - samples[u32(part.a.y) + i].xyz) * vec3f(0.35, 1.0, 1.0);
                v = max(v, 1.0 - smoothstep(0.45, 1.0, length(off) / part.a.x));
            }
            return v;
        }
    }
}

// One part added to, taken from or crossed with what the parts before it cover.
fn joined(total: f32, part: Part, id: vec2i, place: vec2f) -> f32 {
    var v = covered(part, id, place);
    if part.inverted == 1u { v = 1.0 - v; }
    switch part.how {
        case 0u: { return total + (v - total * v); }
        case 1u: { return total * (1.0 - v); }
        default: { return total * v; }
    }
}

fn cover(mask: Mask, id: vec2i, place: vec2f) -> f32 {
    var total = 0.0;
    // Most masks have one part or two, and those need no loop.
    if mask.count > 0u { total = joined(total, parts[mask.first], id, place); }
    if mask.count > 1u { total = joined(total, parts[mask.first + 1u], id, place); }
    for (var i = mask.first + 2u; i < mask.first + mask.count; i++) {
        total = joined(total, parts[i], id, place);
    }
    if mask.inverted == 1u { return 1.0 - total; }
    return total;
}

// Evenly spread from 0 to 1, and different in each channel ("interleaved gradient
// noise", Jimenez, 2014).
fn scatter(id: vec2i, layer: u32) -> vec4f {
    let v = fract(52.9829189 * fract(dot(vec2f(id), vec2f(0.06711056, 0.00583715))));
    return fract(v + vec4f(0.0, 0.25, 0.5, 0.75) + f32(layer) * 0.618);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let px = id.xy + region.start;
    if any(px >= region.end) { return; }
    let pixel = vec2i(px) + g.offset;
    let h = g.matrix * vec3f(vec2f(pixel) + 0.5, 1.0);
    var place = h.xy / max(h.z, 1e-3);
    if g.lens == 1u {
        let at = min(length(place) / g.reach, 1.0) * 255.0;
        let i = min(u32(at), 254u);
        place *= mix(lens[i], lens[i + 1u], at - f32(i)).y;
    }
    // Each of the four is written out: a graphics card goes through a loop one
    // step at a time.
    var v = vec4f(cover(masks[0], vec2i(px), place), cover(masks[1], vec2i(px), place),
        cover(masks[2], vec2i(px), place), cover(masks[3], vec2i(px), place));
    // A little noise hides the steps between bytes in wide gradients. Nothing and
    // everything stay exactly that. It keeps to the picture, so that a part drawn
    // on its own, or after moving the picture, comes out the same.
    v += (scatter(pixel - g.anchor, p.layer) - 0.5) * 0.99 / 255.0;
    textureStore(covers, px, p.layer, clamp(v, vec4f(0.0), vec4f(1.0)));
}
