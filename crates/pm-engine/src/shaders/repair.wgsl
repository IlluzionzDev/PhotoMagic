// Reads the photo with its spots repaired. Nothing is stored: a place inside a
// spot is read from the source of that spot instead. Shared by the stage that
// draws the photo and the one that compares the edges of spots.

struct Params {
    matrix: mat3x3f,    // output pixel to a place on the sensor, before the lens;
                        // centred, with half the diagonal as the unit
    to_uv_x: vec4f,     // from there to texture coordinates
    to_uv_y: vec4f,
    luma: vec4f,        // camera colour to luminance
    level: f32,         // which mip level to read
    sharp: u32,         // 1 = careful resampling, for full resolution
    lens: u32,          // 1 = there is a lens to correct
    reach: f32,         // the distance of the last lens entry
    blurred: u32,       // 1 = something is out of focus
    spread: f32,        // how far apart to read, in pixels, for a picture that is
                        // shown at between half and all of its size; or 0
    offset: vec2i,      // where this part begins in the whole view
    anchor: vec2i,      // a pixel that stays on the same part of the picture
    extent: vec2u,      // how much is drawn; the textures can be larger
    full: vec4f,        // the level at which each colour of the sensor is full,
                        // and 1 if that is known
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> lens: array<vec4f, 256>;
@group(0) @binding(2) var photo: texture_2d<f32>;
@group(0) @binding(5) var smooth_sampler: sampler;
// Half the photo's size, the number of spots, and where the edges begin. Then
// three entries for each spot:
//   radius, radius without its feather, opacity, kind (heal, clone, red-eye)
//   offset to the source, how much to darken, softness of the edges
//   first piece of its line, number of pieces, how quickly edges lose influence
// or if something is removed there (another kind):
//   radius that is painted over, with and without its soft edge, opacity, kind
//   the area that was filled: left, top, right, bottom
//   first piece, number of pieces, first layer of the fill, mip level with pixels
//       of the same size as in the fill
// Then two entries for each piece of a line:
//   both ends
//   first edge that matters to it, number of edges
// Then the edges: place, spot, mip level.
@group(0) @binding(9) var<storage, read> spots: array<vec4f>;
// Where the list of each cell starts, then the spots in each cell.
@group(0) @binding(10) var<storage, read> lists: array<u32>;
// The photo at half its size, whatever `photo` is.
@group(0) @binding(13) var half_photo: texture_2d<f32>;
// For each removed thing its colours, and then where it looks the same.
@group(0) @binding(14) var fills: texture_2d_array<f32>;

const SHARP = -1.0;         // a level: full resolution, read carefully
const CELLS = 64u;          // from side to side, and from top to bottom
const FLOOR = 0.002;        // keeps the noise in deep shadows from counting
const FILL_SIDE = 512.0;

// Catmull-Rom interpolation (as nine bilinear reads). Bilinear alone would
// soften the picture.
fn sample_sharp(uv: vec2f) -> vec4f {
    let size = vec2f(textureDimensions(photo));
    let at = uv * size;
    let middle = floor(at - 0.5) + 0.5;
    let f = at - middle;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    // Not arrays, although these are lists: the software renderer that comes with
    // Windows (10.0.26100) writes past the end of its own memory when it reads those.
    let x = vec3f(middle.x - 1.0, middle.x + w2.x / w12.x, middle.x + 2.0);
    let y = vec3f(middle.y - 1.0, middle.y + w2.y / w12.y, middle.y + 2.0);
    let wx = vec3f(w0.x, w12.x, w3.x);
    let wy = vec3f(w0.y, w12.y, w3.y);
    // Each of the nine is written out: as a loop this takes three times as long,
    // since graphics cards go through a loop one step at a time.
    var sum = vec4f(0.0);
    sum += textureSampleLevel(photo, smooth_sampler, vec2f(x[0], y[0]) / size, 0.0) * wx[0] * wy[0];
    sum += textureSampleLevel(photo, smooth_sampler, vec2f(x[1], y[0]) / size, 0.0) * wx[1] * wy[0];
    sum += textureSampleLevel(photo, smooth_sampler, vec2f(x[2], y[0]) / size, 0.0) * wx[2] * wy[0];
    sum += textureSampleLevel(photo, smooth_sampler, vec2f(x[0], y[1]) / size, 0.0) * wx[0] * wy[1];
    sum += textureSampleLevel(photo, smooth_sampler, vec2f(x[1], y[1]) / size, 0.0) * wx[1] * wy[1];
    sum += textureSampleLevel(photo, smooth_sampler, vec2f(x[2], y[1]) / size, 0.0) * wx[2] * wy[1];
    sum += textureSampleLevel(photo, smooth_sampler, vec2f(x[0], y[2]) / size, 0.0) * wx[0] * wy[2];
    sum += textureSampleLevel(photo, smooth_sampler, vec2f(x[1], y[2]) / size, 0.0) * wx[1] * wy[2];
    sum += textureSampleLevel(photo, smooth_sampler, vec2f(x[2], y[2]) / size, 0.0) * wx[2] * wy[2];
    return sum;
}

// For a picture shown at between half and all of its size. A pixel of the
// screen then covers more than one pixel of the photo and less than four, and
// one read in the middle of it would skip some of them: fine patterns turn
// into coarser ones that are not in the photo, and noise looks rougher than it
// is. Four reads spread over what the pixel covers take all of it in. At full
// size they fall on one place, and at half size on the four pixels there are.
fn sample_wide(uv: vec2f) -> vec4f {
    let by = p.spread / vec2f(textureDimensions(photo));
    return 0.25 * (textureSampleLevel(photo, smooth_sampler, uv - by, 0.0)
        + textureSampleLevel(photo, smooth_sampler, uv + vec2f(by.x, -by.y), 0.0)
        + textureSampleLevel(photo, smooth_sampler, uv + vec2f(-by.x, by.y), 0.0)
        + textureSampleLevel(photo, smooth_sampler, uv + by, 0.0));
}

fn sample(uv: vec2f, level: f32) -> vec4f {
    if level == SHARP { return sample_sharp(uv); }
    if level == 0.0 && p.spread > 0.0 { return sample_wide(uv); }
    return textureSampleLevel(photo, smooth_sampler, uv, level);
}

fn to_uv(place: vec2f) -> vec2f {
    let at = vec3f(place, 1.0);
    return vec2f(dot(p.to_uv_x.xyz, at), dot(p.to_uv_y.xyz, at));
}

fn lens_at(radius: f32) -> vec4f {
    let at = min(radius / p.reach, 1.0) * 255.0;
    let i = min(u32(at), 254u);
    return mix(lens[i], lens[i + 1u], at - f32(i));
}

fn cell_of(place: vec2f) -> u32 {
    let at = (place / spots[0].xy * 0.5 + 0.5) * f32(CELLS);
    let cell = vec2u(clamp(at, vec2f(0.0), vec2f(f32(CELLS) - 1.0)));
    return cell.y * CELLS + cell.x;
}

struct Nearest { far: f32, piece: u32 }

// How far a place is from the line of a spot, and from which piece of it.
fn nearest_piece(spot: u32, place: vec2f) -> Nearest {
    let span = vec4u(spots[spot * 3u + 3u]);
    var nearest = 1e9;
    var piece = 0u;
    for (var i = span.x; i < span.x + 2u * span.y; i += 2u) {
        let along = spots[i].zw - spots[i].xy;
        let away = place - spots[i].xy;
        let t = clamp(dot(away, along) / max(dot(along, along), 1e-12), 0.0, 1.0);
        let far = length(away - along * t);
        if far < nearest { piece = i; }
        nearest = min(nearest, far);
    }
    return Nearest(nearest, piece);
}

struct Cover { amount: f32, piece: u32 }

// How much of a spot there is at a place, from 0 to 1.
fn coverage(spot: u32, place: vec2f) -> Cover {
    let shape = spots[spot * 3u + 1u];
    let line = nearest_piece(spot, place);
    return Cover((1.0 - smoothstep(shape.y, shape.x, line.far)) * shape.z, line.piece);
}

// Whether any spot comes within `margin` of a place.
fn has_spots(place: vec2f, margin: f32) -> bool {
    let cell = cell_of(place);
    for (var i = lists[cell]; i < lists[cell + 1u]; i++) {
        let spot = lists[i];
        if nearest_piece(spot, place).far < spots[spot * 3u + 1u].x + margin { return true; }
    }
    return false;
}

// How much lighter a healed place has to be than its source, in stops of each
// colour. It fits exactly at the edges and changes smoothly in between: for a
// round spot these weights solve Laplace's equation (Poisson's integral). Along a
// line, the edges further down fade out.
fn healing(spot: u32, place: vec2f, piece: u32) -> vec3f {
    let span = vec4u(spots[piece + 1u]);
    let soft = spots[spot * 3u + 2u].w;
    let fade = spots[spot * 3u + 3u].z;
    let first = u32(spots[0].w);
    var sum = vec3f(0.0);
    var weight = 1e-9;
    for (var i = span.x; i < span.x + span.y; i++) {
        let away = place - spots[first + i].xy;
        let far = dot(away, away);
        let near = max(1.0 - far * fade, 0.0);
        let w = near * near / (far + soft);
        sum += edges[i].rgb * w;
        weight += w;
    }
    return sum / weight;
}

// What a spot turns its source into.
fn replaced(spot: u32, place: vec2f, piece: u32, own: vec4f, source: vec4f) -> vec4f {
    let kind = u32(spots[spot * 3u + 1u].w);
    let how = spots[spot * 3u + 2u];
    if kind == 0u {
        let light = max(source.rgb + FLOOR, vec3f(1e-5)) * exp2(healing(spot, place, piece));
        return vec4f(light - FLOOR, source.a);
    }
    if kind == 1u {
        // The corners of the photo are about to be brightened more than its
        // middle, so a copy has to make up for the difference.
        if p.lens == 0u { return source; }
        let gain = lens_at(length(place + how.xy)).w / lens_at(length(place)).w;
        return vec4f(source.rgb * gain, source.a);
    }
    // A pupil that reflects the flash has next to no green or blue. Skin does.
    let red = smoothstep(1.4, 2.0, own.r / max(max(own.g, own.b), 1e-4));
    let grey = vec3f((own.g + own.b) * 0.5 * (1.0 - 0.8 * how.z));
    return vec4f(mix(own.rgb, grey, red), own.a);
}

fn is_red_eye(spot: u32) -> bool {
    return spots[spot * 3u + 1u].w == 2.0;
}

fn is_removed(spot: u32) -> bool {
    return spots[spot * 3u + 1u].w == 3.0;
}

struct Filled { texel: vec4f, shift: vec2f }

// What was put in the place of something. The fill is only a small picture, so
// the finest detail comes from places in the photo that look the same.
fn filled(spot: u32, place: vec2f, level: f32) -> Filled {
    let area = spots[spot * 3u + 2u];
    let how = spots[spot * 3u + 3u];
    let layer = i32(how.z);
    let side = area.zw - area.xy;
    let at = (place - area.xy) / side;
    let colour = max(textureSampleLevel(fills, smooth_sampler, at, layer, 0.0).rgb, vec3f(0.0));
    let texel = at * FILL_SIDE - 0.5;
    let nearest = vec2i(clamp(round(texel), vec2f(0.0), vec2f(FILL_SIDE - 1.0)));
    let shift = textureLoad(fills, nearest, layer + 1, 0).xy / FILL_SIDE * side;
    if level != SHARP && level >= how.w { return Filled(vec4f(colour, 0.0), shift); }

    let first = floor(texel);
    let part = texel - first;
    var detail = vec3f(0.0);
    for (var i = 0; i < 4; i++) {
        let corner = vec2f(f32(i & 1), f32(i >> 1u));
        let weights = mix(1.0 - part, part, corner);
        let cell = vec2i(clamp(first + corner, vec2f(0.0), vec2f(FILL_SIDE - 1.0)));
        let there = textureLoad(fills, cell, layer + 1, 0);
        var ratio = vec3f(1.0);
        if there.z > 0.5 {
            let uv = to_uv(place + there.xy / FILL_SIDE * side);
            let fine = max(sample(uv, level).rgb, vec3f(0.0)) + FLOOR;
            let coarse = textureSampleLevel(half_photo, smooth_sampler, uv, how.w).rgb;
            ratio = clamp(fine / (max(coarse, vec3f(0.0)) + FLOOR), vec3f(0.2), vec3f(5.0));
        }
        detail += ratio * weights.x * weights.y;
    }
    return Filled(vec4f((colour + FLOOR) * detail - FLOOR, 0.0), shift);
}

struct Repaired {
    texel: vec4f,
    // Where most of it came from, and how much lighter that was made.
    shift: vec2f,
    stops: f32,
    share: f32,
}

// The photo without any spots. See `earlier.wgsl`.
fn repaired_0(place: vec2f, level: f32, before: u32) -> vec4f {
    return sample(to_uv(place), level);
}

// Only the spots below `before` count.
fn repaired(place: vec2f, level: f32, before: u32) -> Repaired {
    var all = Repaired(sample(to_uv(place), level), vec2f(0.0), 0.0, 0.0);
    let cell = cell_of(place);
    for (var i = lists[cell]; i < lists[cell + 1u]; i++) {
        let spot = lists[i];
        if spot >= before { break; }
        let cover = coverage(spot, place);
        let covered = cover.amount;
        if covered <= 0.0 { continue; }
        var source = all.texel;
        var shift = spots[spot * 3u + 2u].xy;
        var fixed = vec4f(0.0);
        if is_removed(spot) {
            let fill = filled(spot, place, level);
            shift = fill.shift;
            source = sample(to_uv(place + shift), max(level, 0.0));
            fixed = fill.texel;
        } else {
            if !is_red_eye(spot) { source = repaired_4(place + shift, level, spot); }
            fixed = replaced(spot, place, cover.piece, all.texel, source);
        }
        if !is_red_eye(spot) && covered >= all.share {
            all.shift = shift;
            all.stops = log2(max(dot(fixed.rgb, p.luma.xyz) + FLOOR, 1e-5)
                / max(dot(source.rgb, p.luma.xyz) + FLOOR, 1e-5));
            all.share = covered;
        }
        all.texel = mix(all.texel, fixed, covered);
    }
    return all;
}

