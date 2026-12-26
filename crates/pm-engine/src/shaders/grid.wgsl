// Thumbnails with everything that is marked on them, as one instanced draw.

struct Params { srgb_to_display: mat3x3f, size: vec2f, scale: f32, surround: f32 }
struct Cell {
    @location(0) card: vec4f,    // x, y, width, height of the whole cell in pixels
    @location(1) photo: vec4f,   // where the picture is
    @location(2) layer: u32,     // atlas layer, or NONE while loading
    // bit 0: current, 1: edited, 2: selected, 3-5: stars, 6-7: picked or rejected,
    // 8-10: label, 11: virtual copy, 12: missing, 13: faded, 14: out of focus,
    // 15: eyes closed
    @location(3) state: u32,
    @location(4) stack: u32,     // place, and count in the upper half
    @location(5) footer: f32,    // height of the strip for stars and flags
}
struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) at: vec2f,
    @location(1) @interpolate(flat) card: vec4f,
    @location(2) @interpolate(flat) photo: vec4f,
    @location(3) @interpolate(flat) layer: u32,
    @location(4) @interpolate(flat) state: u32,
    @location(5) @interpolate(flat) stack: u32,
    @location(6) @interpolate(flat) footer: f32,
}

const NONE = 0xffffffffu;

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var atlas: texture_2d_array<f32>;
@group(0) @binding(2) var smooth_sampler: sampler;

fn decode(x: vec3f) -> vec3f {
    return select(pow((x + 0.055) / 1.055, vec3f(2.4)), x / 12.92, x <= vec3f(0.04045));
}
fn encode(x: vec3f) -> vec3f {
    let high = 1.055 * pow(max(x, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055;
    return select(high, x * 12.92, x <= vec3f(0.0031308));
}
fn shown(srgb: vec3f) -> vec3f { return encode(p.srgb_to_display * decode(srgb)); }

@vertex
fn vertex(@builtin(vertex_index) index: u32, cell: Cell) -> Vertex {
    let corner = vec2f(f32(index & 1u), f32(index >> 1u));
    let at = cell.card.xy + corner * cell.card.zw;
    var out: Vertex;
    out.position = vec4f(at / p.size * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0);
    out.at = at;
    out.card = cell.card;
    out.photo = cell.photo;
    out.layer = cell.layer;
    out.state = cell.state;
    out.stack = cell.stack;
    out.footer = cell.footer;
    return out;
}

// Distances to shapes, below zero inside.
fn box(at: vec2f, half_size: vec2f, corner: f32) -> f32 {
    let q = abs(at) - half_size + corner;
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - corner;
}
fn line(at: vec2f, a: vec2f, b: vec2f, half_width: f32) -> f32 {
    let along = clamp(dot(at - a, b - a) / dot(b - a, b - a), 0.0, 1.0);
    return length(at - a - (b - a) * along) - half_width;
}
fn star(from_centre: vec2f, radius: f32) -> f32 {
    // Folded along the star's lines of symmetry, leaving one edge to measure.
    let step = 1.2566371;
    let angle = atan2(from_centre.x, -from_centre.y);
    let folded = abs(angle - step * round(angle / step));
    let at = length(from_centre) * vec2f(sin(folded), cos(folded));
    let tip = vec2f(0.0, radius);
    let notch = radius * 0.46 * vec2f(sin(step * 0.5), cos(step * 0.5));
    let edge = notch - tip;
    let outward = normalize(vec2f(-edge.y, edge.x));
    return dot(at - tip, outward);
}
fn triangle_right(at: vec2f, width: f32, half_height: f32) -> f32 {
    let slope = normalize(vec2f(half_height, width));
    return max(-at.x, dot(vec2f(at.x - width, abs(at.y)), slope));
}
// Which of the seven strokes make up each digit: top, both upper sides, middle,
// both lower sides and bottom.
fn digit(at: vec2f, value: u32, half_size: vec2f, half_width: f32) -> f32 {
    var strokes = array<u32, 10>(119u, 36u, 93u, 109u, 46u, 107u, 123u, 37u, 127u, 111u);
    let bits = strokes[value % 10u];
    let w = half_size.x;
    let h = half_size.y;
    var d = 1000.0;
    if (bits & 1u) != 0u { d = min(d, line(at, vec2f(-w, -h), vec2f(w, -h), half_width)); }
    if (bits & 2u) != 0u { d = min(d, line(at, vec2f(-w, -h), vec2f(-w, 0.0), half_width)); }
    if (bits & 4u) != 0u { d = min(d, line(at, vec2f(w, -h), vec2f(w, 0.0), half_width)); }
    if (bits & 8u) != 0u { d = min(d, line(at, vec2f(-w, 0.0), vec2f(w, 0.0), half_width)); }
    if (bits & 16u) != 0u { d = min(d, line(at, vec2f(-w, 0.0), vec2f(-w, h), half_width)); }
    if (bits & 32u) != 0u { d = min(d, line(at, vec2f(w, 0.0), vec2f(w, h), half_width)); }
    if (bits & 64u) != 0u { d = min(d, line(at, vec2f(-w, h), vec2f(w, h), half_width)); }
    return d;
}
fn cover(distance: f32) -> f32 { return clamp(0.5 - distance, 0.0, 1.0); }

fn label_colour(label: u32) -> vec3f {
    switch label {
        case 1u: { return vec3f(0.86, 0.27, 0.24); }
        case 2u: { return vec3f(0.90, 0.76, 0.22); }
        case 3u: { return vec3f(0.35, 0.68, 0.32); }
        case 4u: { return vec3f(0.27, 0.52, 0.88); }
        default: { return vec3f(0.62, 0.40, 0.82); }
    }
}

@fragment
fn fragment(in: Vertex) -> @location(0) vec4f {
    let s = p.scale;
    let current = (in.state & 1u) != 0u;
    let selected = (in.state & 5u) != 0u;
    let stars = in.state >> 3u & 7u;
    let flag = in.state >> 6u & 3u;
    let label = in.state >> 8u & 7u;
    let is_light = p.surround > 0.4;

    // The card. Chosen photos are a little brighter, with a thin line around the card.
    // Bright or coloured areas next to a photo change how it looks, so both stay small.
    // Labels are the exception.
    let card_middle = in.card.xy + in.card.zw * 0.5;
    let card_edge = box(in.at - card_middle, in.card.zw * 0.5, 5.0 * s);
    let compact = in.footer == 0.0;
    let lit = selected && !compact;
    let raise = select(select(0.045, 0.10, lit), 0.14, current && lit);
    var card = vec3f(p.surround + raise * select(1.0, 1.55, is_light));
    if label != 0u {
        card = mix(card, label_colour(label), select(0.38, 0.62, lit));
    }
    let accent = select(vec3f(0.95, 0.71, 0.27), vec3f(0.70, 0.40, 0.07), is_light);
    let line_colour = mix(vec3f(select(0.60, 0.30, is_light)), accent, select(0.45, 1.0, current));
    if lit {
        let ring = 1.0 - cover(card_edge + select(1.25, 2.0, current) * s);
        card = mix(card, line_colour, ring);
    }
    let has_card = in.card.z > in.photo.z + 0.5 || in.footer > 0.0;
    var colour = vec4f(shown(card), select(0.0, cover(card_edge), has_card));

    // The picture.
    let photo_middle = in.photo.xy + in.photo.zw * 0.5;
    let corner = select(3.0 * s, 0.0, in.card.z - in.photo.z > 3.0 * s && in.footer == 0.0);
    let photo_edge = box(in.at - photo_middle, in.photo.zw * 0.5, corner);
    let uv = (in.at - in.photo.xy) / in.photo.zw;
    let image = textureSampleLevel(atlas, smooth_sampler, uv, min(in.layer, 1023u), 0.0).rgb;
    var picture = select(shown(image), vec3f(p.surround + 0.03), in.layer == NONE);
    if (in.state & 0x2000u) != 0u { picture = mix(picture, vec3f(p.surround), 0.62); }
    let inside = cover(photo_edge);
    colour = vec4f(mix(colour.rgb, picture, inside), max(colour.a, inside));

    let ink = select(vec3f(0.86), vec3f(0.10), is_light);
    // Badges shrink with the picture, so that they never hide much of it.
    let b = s * clamp(min(in.photo.z, in.photo.w) / (120.0 * s), 0.55, 1.0);
    let from_corner = in.photo.xy + in.photo.zw - in.at;
    var badge = 0.0;
    if (in.state & 2u) != 0u {
        // Two small sliders say that a photo has been edited.
        let at = from_corner - vec2f(13.0, 12.0) * b;
        let back = cover(box(at, vec2f(9.0, 8.0) * b, 3.0 * b));
        var lines = min(
            line(at, vec2f(-5.0, -2.8) * b, vec2f(5.0, -2.8) * b, 0.6 * b),
            line(at, vec2f(-5.0, 2.8) * b, vec2f(5.0, 2.8) * b, 0.6 * b));
        lines = min(lines, min(length(at - vec2f(-1.8, -2.8) * b), length(at - vec2f(2.0, 2.8) * b)) - 2.0 * b);
        colour = vec4f(mix(colour.rgb, vec3f(0.07), back * 0.72), max(colour.a, back * inside));
        colour = vec4f(mix(colour.rgb, vec3f(0.92), cover(lines) * inside), colour.a);
        badge = 22.0 * b;
    }
    if (in.state & 0x1000u) != 0u {
        // An exclamation mark for a file that is not there.
        let at = from_corner - vec2f(12.0 * b + badge, 12.0 * b);
        let back = cover(length(at) - 8.0 * b);
        let mark = min(line(at, vec2f(0.0, 4.2) * b, vec2f(0.0, -0.4) * b, 1.0 * b), length(at + vec2f(0.0, 3.8) * b) - 1.2 * b);
        colour = vec4f(mix(colour.rgb, vec3f(0.80, 0.30, 0.20), back * inside), colour.a);
        colour = vec4f(mix(colour.rgb, vec3f(1.0), cover(mark) * inside), colour.a);
    }
    if (in.state & 0x800u) != 0u {
        // A turned-up corner for a virtual copy.
        let at = vec2f(in.at.x - in.photo.x, in.photo.y + in.photo.w - in.at.y);
        let fold = cover((at.x + at.y - 16.0 * b) * 0.7071) * inside;
        colour = vec4f(mix(colour.rgb, vec3f(0.90), fold), colour.a);
        let shade = cover(abs(at.x + at.y - 16.0 * b) * 0.7071 - 0.8 * b) * inside;
        colour = vec4f(mix(colour.rgb, vec3f(0.12), shade), colour.a);
    }
    // What a look at the photo has found wrong with it, in the upper right corner.
    let from_top_right = vec2f(in.photo.x + in.photo.z - in.at.x, in.at.y - in.photo.y);
    var corner_used = 0.0;
    if (in.state & 0x8000u) != 0u {
        // A closed eye: a lid with three lashes.
        let at = from_top_right - vec2f(13.0, 12.0) * b;
        let back = cover(box(at, vec2f(9.0, 8.0) * b, 3.0 * b));
        let lid = max(abs(length(at + vec2f(0.0, 5.6) * b) - 7.4 * b) - 0.65 * b, -at.y - 1.6 * b);
        var eye = min(lid, line(at, vec2f(0.0, 2.2) * b, vec2f(0.0, 4.6) * b, 0.6 * b));
        let side = vec2f(abs(at.x), at.y);
        eye = min(eye, line(side, vec2f(3.6, 1.2) * b, vec2f(4.9, 3.3) * b, 0.6 * b));
        colour = vec4f(mix(colour.rgb, vec3f(0.07), back * 0.72 * inside), colour.a);
        colour = vec4f(mix(colour.rgb, vec3f(0.92), cover(eye) * inside), colour.a);
        corner_used = 22.0 * b;
    }
    if (in.state & 0x4000u) != 0u {
        // A spot that fades out.
        let at = from_top_right - vec2f(13.0 * b + corner_used, 12.0 * b);
        let back = cover(box(at, vec2f(9.0, 8.0) * b, 3.0 * b));
        let spot = 1.0 - smoothstep(0.5 * b, 6.0 * b, length(at));
        colour = vec4f(mix(colour.rgb, vec3f(0.07), back * 0.72 * inside), colour.a);
        colour = vec4f(mix(colour.rgb, vec3f(0.92), spot * inside), colour.a);
    }
    let count = in.stack >> 16u;
    if count > 1u {
        // The top photo shows how many there are, and the rest a small bar.
        let at = in.at - in.photo.xy - vec2f(15.0, 13.0) * b;
        let two = count > 9u;
        let back = cover(box(at, vec2f(select(8.0, 11.0, two), 8.0) * b, 3.0 * b));
        if (in.stack & 0xffffu) == 1u {
            let size = vec2f(2.3, 4.0) * b;
            var shape = digit(at - vec2f(select(0.0, 4.0, two) * b, 0.0), min(count, 99u) % 10u, size, 0.75 * b);
            if two {
                shape = min(shape, digit(at + vec2f(4.0 * b, 0.0), min(count, 99u) / 10u, size, 0.75 * b));
            }
            colour = vec4f(mix(colour.rgb, vec3f(0.07), back * 0.78 * inside), colour.a);
            colour = vec4f(mix(colour.rgb, vec3f(0.95), cover(shape) * inside), colour.a);
        }
        let bar = cover(box(in.at - in.photo.xy - vec2f(1.5 * b, in.photo.w * 0.5), vec2f(1.5 * b, in.photo.w * 0.5), 0.0));
        colour = vec4f(mix(colour.rgb, vec3f(0.88), bar * inside), colour.a);
    }

    // Without a footer, stars and flags go on the picture itself.
    let width = select(in.card.z, in.photo.z, compact);
    let unit = select(1.0, 0.72, compact) * s * clamp(width / (92.0 * s), 0.55, 1.0);
    let row = select(
        vec2f(in.card.x + 7.0 * s, in.card.y + in.card.w - in.footer * 0.5 - 1.0 * s),
        vec2f(in.photo.x + 4.0 * s, in.photo.y + in.photo.w - 8.0 * unit), compact);
    if compact && (stars != 0u || flag != 0u) {
        let shade = clamp(1.0 - (in.photo.y + in.photo.w - in.at.y) / (20.0 * unit), 0.0, 1.0);
        colour = vec4f(mix(colour.rgb, vec3f(0.0), shade * 0.6 * inside), colour.a);
    }
    let mark_ink = select(ink, vec3f(0.95), compact);
    var marks = 1000.0;
    let at_flag = in.at - row - vec2f(5.0 * unit, 0.0);
    if flag == 1u {
        marks = min(line(at_flag, vec2f(-3.5, -5.0) * unit, vec2f(-3.5, 5.0) * unit, 0.8 * unit),
            triangle_right(at_flag - vec2f(-3.0, -1.8) * unit, 8.0 * unit, 3.4 * unit));
    } else if flag == 2u {
        marks = min(line(at_flag, vec2f(-3.4, -3.4) * unit, vec2f(3.4, 3.4) * unit, 1.0 * unit),
            line(at_flag, vec2f(-3.4, 3.4) * unit, vec2f(3.4, -3.4) * unit, 1.0 * unit));
    }
    let slot = 12.0 * unit;
    let at_stars = in.at - row - vec2f(select(20.0, 20.0 * f32(flag != 0u) + 5.0 * f32(flag == 0u), compact) * unit, 0.0);
    let which = clamp(round(at_stars.x / slot), 0.0, 4.0);
    let from_star = at_stars - vec2f(which * slot, 0.0);
    if u32(which) < stars {
        marks = min(marks, star(from_star, 5.4 * unit));
    } else if !compact && selected {
        // Faint dots to click on.
        colour = vec4f(mix(colour.rgb, mark_ink, cover(length(from_star) - 1.0 * unit) * select(0.22, 0.5, current)), colour.a);
    }
    colour = vec4f(mix(colour.rgb, mark_ink, cover(marks)), colour.a);

    if compact && selected {
        // A bright line around the picture instead of a card.
        let ring = inside * (1.0 - cover(photo_edge + select(1.5, 2.0, current) * s));
        colour = vec4f(mix(colour.rgb, line_colour, ring), colour.a);
    }
    return colour;
}
