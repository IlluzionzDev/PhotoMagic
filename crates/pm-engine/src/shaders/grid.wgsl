// Thumbnails with everything that is marked on them, as one instanced draw.

struct Params { srgb_to_display: mat3x3f, size: vec2f, scale: f32, surround: f32 }
struct Cell {
    @location(0) place: vec4f,   // x, y, width, height of the space for the picture, in pixels
    @location(1) photo: vec4f,   // where the picture is within it
    @location(2) layer: u32,     // atlas layer, or NONE while loading
    // bit 0: current, 1: edited, 2: selected, 3-5: stars, 6-7: picked or rejected,
    // 8-10: label, 11: virtual copy, 12: missing, 13: faded, 14: out of focus,
    // 15: eyes closed, 16: under the pointer, 17-18: can be ticked, and is,
    // 19: in the library already
    @location(3) state: u32,
    @location(4) stack: u32,     // place, and count in the upper half
    @location(5) around: vec2f,  // room for a ring, and below that for stars and flags
    @location(6) before: u32,    // the layer that this picture takes the place of
    @location(7) share: f32,     // how much of the new one is there already
}
struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) at: vec2f,
    @location(1) @interpolate(flat) place: vec4f,
    @location(2) @interpolate(flat) photo: vec4f,
    @location(3) @interpolate(flat) layer: u32,
    @location(4) @interpolate(flat) state: u32,
    @location(5) @interpolate(flat) stack: u32,
    @location(6) @interpolate(flat) around: vec2f,
    @location(7) @interpolate(flat) before: u32,
    @location(8) @interpolate(flat) share: f32,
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
    let ring = vec2f(cell.around.x);
    let all = cell.place.zw + 2.0 * ring + vec2f(0.0, cell.around.y);
    let at = cell.place.xy - ring + corner * all;
    var out: Vertex;
    out.position = vec4f(at / p.size * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0);
    out.at = at;
    out.place = cell.place;
    out.photo = cell.photo;
    out.layer = cell.layer;
    out.state = cell.state;
    out.stack = cell.stack;
    out.around = cell.around;
    out.before = cell.before;
    out.share = cell.share;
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

// Ink on top of what is there. Colours are not multiplied by how opaque they are.
fn over(under: vec4f, ink: vec3f, opaque: f32) -> vec4f {
    let alpha = opaque + under.a * (1.0 - opaque);
    let sum = ink * opaque + under.rgb * under.a * (1.0 - opaque);
    return vec4f(sum / max(alpha, 1e-5), alpha);
}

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
    // Shows where to click.
    let open = selected || (in.state & 0x10000u) != 0u;
    let stars = in.state >> 3u & 7u;
    let flag = in.state >> 6u & 3u;
    let label = in.state >> 8u & 7u;
    let is_light = p.surround > 0.4;
    let ring_room = in.around.x;
    let compact = in.around.y == 0.0;

    // The picture. Nothing coloured or bright goes next to it except a thin ring, as
    // that would change how the photo looks.
    let photo_middle = in.photo.xy + in.photo.zw * 0.5;
    let photo_edge = box(in.at - photo_middle, in.photo.zw * 0.5, 3.0 * s);
    let uv = (in.at - in.photo.xy) / in.photo.zw;
    var image = textureSampleLevel(atlas, smooth_sampler, uv, min(in.layer, 1023u), 0.0).rgb;
    if in.share < 1.0 {
        let before = textureSampleLevel(atlas, smooth_sampler, uv, in.before, 0.0).rgb;
        image = mix(before, image, in.share);
    }
    let blank = vec3f(p.surround + select(0.045, -0.05, is_light));
    var picture = select(shown(image), blank, in.layer == NONE);
    if (in.state & 0x2000u) != 0u {
        // Something to pass over, that can still be told from the others.
        picture = mix(picture, vec3f(p.surround), 0.45);
    }
    let inside = cover(photo_edge);
    var colour = vec4f(picture, inside);
    if selected && ring_room > 0.0 {
        let accent = select(vec3f(0.95, 0.71, 0.27), vec3f(0.72, 0.42, 0.05), is_light);
        let plain = vec3f(select(0.80, 0.34, is_light));
        let near = 0.34 * ring_room;
        let far = select(0.76, 0.92, current) * ring_room;
        let ring = cover(max(near - photo_edge, photo_edge - far));
        colour = over(colour, shown(select(plain, accent, current)), ring);
    }

    let ink = select(vec3f(0.86), vec3f(0.10), is_light);
    // Badges shrink with the picture, so that they never hide much of it. All in a row
    // are equally high, so theirs are equally large.
    let b = s * clamp(in.place.w / (120.0 * s), 0.55, 1.0);
    let from_corner = in.photo.xy + in.photo.zw - in.at;
    let from_top_right = vec2f(in.photo.x + in.photo.z - in.at.x, in.at.y - in.photo.y);

    // Under the picture: stars on the left, and a flag and the label on the right.
    // `mark_unit` in `grid.rs` tells the app how large they are. Without room there,
    // they go on the picture itself, along its lower edge.
    let has_tag = label != 0u;
    let is_marked = stars != 0u || flag != 0u || has_tag;
    let place = select(in.place, in.photo, compact);
    let below = s * clamp(min(place.w / (147.0 * s), place.z / (98.0 * s)), 0.55, 1.0);
    let on_it = s * clamp(in.place.w / (115.0 * s), 0.5, 0.8);
    // With five stars, a flag and a label have to fit in next to them.
    // On a narrow picture a number and one star say the same.
    let brief = compact && place.z < 62.0 * s && stars > 1u;
    let for_stars = select(12.0 * f32(stars), 21.0, brief);
    let needed = for_stars + select(0.0, 16.0, flag != 0u) + select(0.0, 18.0, has_tag) + 8.0;
    let unit = select(below, min(on_it, place.z / needed), compact);
    // What else is there goes above them.
    let lift = select(0.0, 16.0 * unit, compact && is_marked);
    var badge = 0.0;
    var corner_used = 0.0;
    if (in.state & 2u) != 0u {
        // Two small sliders say that a photo has been edited.
        let at = from_corner - vec2f(13.0 * b, 12.0 * b + lift);
        let back = cover(box(at, vec2f(9.0, 8.0) * b, 3.0 * b));
        var lines = min(
            line(at, vec2f(-5.0, -2.8) * b, vec2f(5.0, -2.8) * b, 0.6 * b),
            line(at, vec2f(-5.0, 2.8) * b, vec2f(5.0, 2.8) * b, 0.6 * b));
        lines = min(lines, min(length(at - vec2f(-1.8, -2.8) * b), length(at - vec2f(2.0, 2.8) * b)) - 2.0 * b);
        colour = vec4f(mix(colour.rgb, vec3f(0.07), back * 0.72), max(colour.a, back * inside));
        colour = vec4f(mix(colour.rgb, vec3f(0.92), cover(lines) * inside), colour.a);
        badge = 22.0 * b;
    }
    if (in.state & 0x80000u) != 0u {
        // Two photos, one behind the other, for something the library has.
        let at = vec2f(13.0, 12.0) * b - from_corner;
        let back = cover(box(at, vec2f(9.0, 8.0) * b, 3.0 * b));
        var shape = abs(box(at - vec2f(-1.4, 1.3) * b, vec2f(4.2, 3.1) * b, 0.8 * b)) - 0.55 * b;
        shape = min(shape, line(at, vec2f(-2.4, -4.2) * b, vec2f(5.2, -4.2) * b, 0.55 * b));
        shape = min(shape, line(at, vec2f(5.2, -4.2) * b, vec2f(5.2, 1.6) * b, 0.55 * b));
        colour = vec4f(mix(colour.rgb, vec3f(0.07), back * 0.72 * inside), colour.a);
        colour = vec4f(mix(colour.rgb, vec3f(0.92), cover(shape) * inside), colour.a);
    }
    if (in.state & 0x1000u) != 0u {
        // An exclamation mark for a file that is not there.
        let at = from_corner - vec2f(12.0 * b + badge, 12.0 * b + lift);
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
    if (in.state & 0x8000u) != 0u {
        // A closed eye: a lid with three lashes.
        let at = from_top_right - vec2f(13.0 * b + corner_used, 12.0 * b);
        let back = cover(box(at, vec2f(9.0, 8.0) * b, 3.0 * b));
        let lid = max(abs(length(at + vec2f(0.0, 5.6) * b) - 7.4 * b) - 0.65 * b, -at.y - 1.6 * b);
        var eye = min(lid, line(at, vec2f(0.0, 2.2) * b, vec2f(0.0, 4.6) * b, 0.6 * b));
        let side = vec2f(abs(at.x), at.y);
        eye = min(eye, line(side, vec2f(3.6, 1.2) * b, vec2f(4.9, 3.3) * b, 0.6 * b));
        colour = vec4f(mix(colour.rgb, vec3f(0.07), back * 0.72 * inside), colour.a);
        colour = vec4f(mix(colour.rgb, vec3f(0.92), cover(eye) * inside), colour.a);
        corner_used += 22.0 * b;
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

    if (in.state & 0x20000u) != 0u {
        // A round box to tick.
        let on = (in.state & 0x40000u) != 0u;
        let at = in.at - in.photo.xy - vec2f(15.0, 15.0) * b;
        let edge = length(at) - 8.5 * b;
        let tick = min(line(at, vec2f(-3.8, 0.3) * b, vec2f(-1.2, 3.0) * b, 0.95 * b),
            line(at, vec2f(-1.2, 3.0) * b, vec2f(4.0, -2.8) * b, 0.95 * b));
        colour = vec4f(mix(colour.rgb, select(vec3f(0.07), vec3f(0.96), on), cover(edge) * select(0.45, 1.0, on)), colour.a);
        if on {
            colour = vec4f(mix(colour.rgb, vec3f(0.07), cover(tick)), colour.a);
        } else {
            colour = vec4f(mix(colour.rgb, vec3f(0.92), cover(abs(edge) - 0.7 * b)), colour.a);
        }
    }

    let bottom = place.y + place.w;
    let above = 9.0 * unit;
    let middle = select(bottom + ring_room + in.around.y * 0.5 - 1.0 * s, bottom - above, compact);
    if compact && is_marked {
        let shade = smoothstep(0.0, 1.0, 1.0 - (bottom - in.at.y) / (above + 17.0 * unit));
        colour = vec4f(mix(colour.rgb, vec3f(0.0), shade * 0.62 * inside), colour.a);
    }
    let aside = select(0.0, 5.0 * unit, compact);
    let mark_ink = select(ink, vec3f(0.96), compact);
    let at_stars = in.at - vec2f(place.x + aside + 5.0 * unit, middle);
    let slot = 12.0 * unit;
    let which = clamp(round(at_stars.x / slot), 0.0, 4.0);
    let from_star = at_stars - vec2f(which * slot, 0.0);
    if brief {
        let number = digit(at_stars + vec2f(0.4, 0.0) * unit, stars, vec2f(2.3, 4.0) * unit, 0.8 * unit);
        colour = over(colour, mark_ink, cover(min(number, star(at_stars - vec2f(10.4 * unit, 0.0), 5.2 * unit))));
    } else if u32(which) < stars {
        colour = over(colour, mark_ink, cover(star(from_star, 5.2 * unit)));
    } else if open && !compact {
        colour = over(colour, mark_ink, cover(length(from_star) - 1.1 * unit) * 0.45);
    }
    let right = place.x + place.z - aside;
    let at_flag = in.at - vec2f(right - select(5.0, 24.0, has_tag) * unit, middle);
    if flag == 2u {
        let cross = min(line(at_flag, vec2f(-3.2, -3.2) * unit, vec2f(3.2, 3.2) * unit, 0.95 * unit),
            line(at_flag, vec2f(-3.2, 3.2) * unit, vec2f(3.2, -3.2) * unit, 0.95 * unit));
        // The photo is faded already, so this need not shout.
        colour = over(colour, mark_ink, cover(cross) * select(0.6, 1.0, compact));
    } else if flag == 1u || (open && !compact) {
        let pole = line(at_flag, vec2f(-3.5, -4.8) * unit, vec2f(-3.5, 4.8) * unit, 0.8 * unit);
        let cloth = triangle_right(at_flag - vec2f(-3.0, -1.7) * unit, 8.0 * unit, 3.4 * unit);
        colour = over(colour, mark_ink, cover(min(pole, cloth)) * select(0.22, 1.0, flag == 1u));
    }
    if has_tag {
        let at = in.at - vec2f(right - 7.0 * unit, middle);
        colour = over(colour, shown(label_colour(label)), cover(box(at, vec2f(7.0, 3.5) * unit, 2.0 * unit)));
    }
    return colour;
}
