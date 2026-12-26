// Fills in the sensor's one-colour-per-pixel mosaic at full resolution.
//
// Green is guessed twice at every red and blue pixel, along the row and along
// the column, and whichever guess leaves smoother colour wins: the decision
// after the fact of D. Menon, S. Andriani and G. Calvagno, "Demosaicing With
// Directional Filtering and a posteriori Decision", IEEE Transactions on Image
// Processing 16(1), 2007. Red and blue follow from their difference to green,
// which changes slowly even across edges.
//
// Each guess is the mean of two ways of correcting the green beside the pixel:
// by how much the pixel's own colour changes over the same distance (J. Hamilton
// and J. Adams, 1997), and by the ratio in which the brightness around it
// changes, which is what a soft lens leaves of fine detail. Within a row or a
// column the calmer side counts for more. Where the mosaic itself changes far
// more one way than the other, that settles the direction before the colours
// are asked. The two guesses are blended by how sure the choice is, which
// avoids maze patterns in flat, noisy areas, and a last step takes out the
// faint chequerboard that filled-in greens leave beside measured ones.
//
// `pm check demosaic` measures all of this against pictures that are known.
//
// The photo is worked on in strips to save memory, with `MARGIN` extra pixels
// around each. Only red and blue pixels have anything to work out before the
// last step, so a scratch pixel stands for two pixels of a row: it holds what
// is being worked out for the red or blue one, and from the second step on what
// the green one beside it measured. That halves what the graphics card has to
// carry, which is what the time goes on.

struct Params {
    black: vec4f,
    scale: vec4f,   // 1 / (white - black)
    wb: vec4f,
    cfa: vec4u,     // colour at each 2x2 position: 0 red, 1 green, 2 blue
    size: vec4u,
    clean: vec4f,   // how much of the samples without noise to use
    full: vec4f,    // where each kind of pixel is full, in parts of white
    fill: vec4f,    // one over what each kind reads when full, with the white balance
}
struct Strip { top: i32, height: i32 }

const MARGIN = 8;

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var raw: texture_2d<u32>;
@group(0) @binding(5) var clean: texture_2d<u32>;
@group(0) @binding(2) var<uniform> strip: Strip;
@group(0) @binding(3) var input: texture_2d<f32>;
@group(0) @binding(4) var output: texture_storage_2d<rgba16float, write>;

// Mirroring about the edge pixel keeps the Bayer pattern in step.
fn mirror(c: vec2i) -> vec2i {
    let last = vec2i(p.size.xy) - 1;
    let q = abs(c);
    return select(q, 2 * last - q, q > last);
}

fn colour_at(c: vec2i) -> u32 {
    return p.cfa[(c.y & 1) * 2 + (c.x & 1)];
}

/// What turns a number from the sensor into a white-balanced reading, for one
/// of the four kinds of pixel.
struct Kind { black: f32, gain: f32, least: f32, most: f32 }

fn kind_at(c: vec2i) -> Kind {
    let i = (c.y & 1) * 2 + (c.x & 1);
    let balance = p.wb[p.cfa[i]];
    return Kind(p.black[i], p.scale[i] * balance, -0.05 * balance, p.full[i] * balance);
}

/// A white-balanced reading: 0 is black, and `most` is as much as this kind of
/// pixel can hold, which the photo itself shows.
fn light(c: vec2i, kind: Kind) -> f32 {
    let q = mirror(c);
    var value = f32(textureLoad(raw, q, 0).r);
    if p.clean.x > 0.0 {
        value = mix(value, f32(textureLoad(clean, q, 0).r), p.clean.x);
    }
    return clamp((value - kind.black) * kind.gain, kind.least, kind.most);
}

/// The sensor pixel at a place in the strip and its margin.
fn sensor_pixel(at: vec2i) -> vec2i {
    return at + vec2i(-MARGIN, strip.top - MARGIN);
}

/// How many scratch pixels there are each way.
fn scratch_size() -> vec2i {
    return vec2i((i32(p.size.x) + 2 * MARGIN + 1) / 2, strip.height + 2 * MARGIN);
}

/// The place of the red or blue pixel that a scratch pixel is for.
fn coloured(id: vec3u) -> vec2i {
    let left = vec2i(i32(id.x) * 2, i32(id.y));
    return left + vec2i(i32(colour_at(sensor_pixel(left)) == 1u), 0);
}

fn scratch_pixel(at: vec2i) -> vec4f {
    return textureLoad(input, clamp(at, vec2i(0), scratch_size() - 1), 0);
}

/// What the scratch picture holds for the red or blue pixel so far from a place.
fn scratch(at: vec2i, dx: i32, dy: i32) -> vec4f {
    return scratch_pixel(vec2i((at.x + dx) >> 1u, at.y + dy));
}

// A guess at green from the green one step away: corrected by how the pixel's
// own colour changes over two steps, and by how the brightness changes. `near`
// is that green, `far` the pixel's colour two steps on and `past` the green
// after it. `back` is the green on the other side.
fn guess(here: f32, back: f32, near: f32, far: f32, past: f32) -> f32 {
    let by_step = near + 0.5 * (here - far);
    // Brightness around the pixel and around the one two steps on.
    let low = vec2f(0.25 * (back + near) + 0.5 * here, 0.25 * (near + past) + 0.5 * far);
    let by_ratio = near * 2.0 * low.x / max(low.x + low.y, 1e-4);
    // Ratios mean nothing around black, where noise goes below it.
    let safe = clamp((min(low.x, low.y) - 0.0003) / 0.0017, 0.0, 1.0);
    return by_step + (by_ratio - by_step) * 0.7 * safe;
}

// How much the readings change in one direction, over seven of them.
fn change(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32, g: f32) -> f32 {
    let high = a - 3.0 * b - c + 6.0 * d - e - 3.0 * f + g;
    return high * high;
}

// 1. How far red or blue is from each guess at green. Stores the difference along
// the row and column, the balanced value, and how much more the mosaic changes
// down the column than along the row.
@compute @workgroup_size(8, 8)
fn differences(@builtin(global_invocation_id) id: vec3u) {
    if any(vec2i(id.xy) >= scratch_size()) { return; }
    let c = sensor_pixel(coloured(id));
    // The row and the column through the pixel, four steps each way: its own
    // colour at every second place, and the two kinds of green between.
    let own = kind_at(c);
    let beside = kind_at(c + vec2i(1, 0));
    let above = kind_at(c + vec2i(0, 1));
    let value = light(c, own);
    let w4 = light(c + vec2i(-4, 0), own); let w3 = light(c + vec2i(-3, 0), beside);
    let w2 = light(c + vec2i(-2, 0), own); let w1 = light(c + vec2i(-1, 0), beside);
    let e1 = light(c + vec2i(1, 0), beside); let e2 = light(c + vec2i(2, 0), own);
    let e3 = light(c + vec2i(3, 0), beside); let e4 = light(c + vec2i(4, 0), own);
    let n4 = light(c + vec2i(0, -4), own); let n3 = light(c + vec2i(0, -3), above);
    let n2 = light(c + vec2i(0, -2), own); let n1 = light(c + vec2i(0, -1), above);
    let s1 = light(c + vec2i(0, 1), above); let s2 = light(c + vec2i(0, 2), own);
    let s3 = light(c + vec2i(0, 3), above); let s4 = light(c + vec2i(0, 4), own);

    // The calmer side of the pixel counts for more.
    let tiny = 1e-5;
    let rough_w = tiny + abs(w1 - e1) + abs(value - w2) + abs(w1 - w3) + abs(w2 - w4);
    let rough_e = tiny + abs(e1 - w1) + abs(value - e2) + abs(e1 - e3) + abs(e2 - e4);
    let rough_n = tiny + abs(n1 - s1) + abs(value - n2) + abs(n1 - n3) + abs(n2 - n4);
    let rough_s = tiny + abs(s1 - n1) + abs(value - s2) + abs(s1 - s3) + abs(s2 - s4);
    let from_w = guess(value, e1, w1, w2, w3);
    let from_e = guess(value, w1, e1, e2, e3);
    let from_n = guess(value, s1, n1, n2, n3);
    let from_s = guess(value, n1, s1, s2, s3);
    let row = (rough_e * from_w + rough_w * from_e) / (rough_w + rough_e);
    let column = (rough_s * from_n + rough_n * from_s) / (rough_n + rough_s);

    let down = max(change(n4, n3, n2, n1, value, s1, s2) + change(n3, n2, n1, value, s1, s2, s3)
        + change(n2, n1, value, s1, s2, s3, s4), 1e-10);
    let along = max(change(w4, w3, w2, w1, value, e1, e2) + change(w3, w2, w1, value, e1, e2, e3)
        + change(w2, w1, value, e1, e2, e3, e4), 1e-10);
    textureStore(output, id.xy, vec4f(value - row, value - column, value, down / (down + along)));
}

// 2. Which guess to trust. Stores the chosen difference, how much of it came
// from the row, the balanced value, and that of the green pixel beside.
@compute @workgroup_size(8, 8)
fn choose(@builtin(global_invocation_id) id: vec3u) {
    if any(vec2i(id.xy) >= scratch_size()) { return; }
    let at = coloured(id);
    let here = scratch(at, 0, 0);
    // d[row][column] at distances of -2, 0 and 2, then the four diagonals.
    let a = scratch(at, -2, -2).xy; let b = scratch(at, 0, -2).xy; let c = scratch(at, 2, -2).xy;
    let d = scratch(at, -2, 0).xy;  let e = here.xy;               let f = scratch(at, 2, 0).xy;
    let g = scratch(at, -2, 2).xy;  let h = scratch(at, 0, 2).xy;  let i = scratch(at, 2, 2).xy;
    let ne = scratch(at, 1, -1).xy; let nw = scratch(at, -1, -1).xy;
    let se = scratch(at, 1, 1).xy;  let sw = scratch(at, -1, 1).xy;
    let along_row = 3.0 * (abs(d.x - e.x) + abs(e.x - f.x)) + abs(nw.x - ne.x) + abs(sw.x - se.x)
        + abs(a.x - b.x) + abs(b.x - c.x) + abs(g.x - h.x) + abs(h.x - i.x);
    let along_column = 3.0 * (abs(b.y - e.y) + abs(e.y - h.y)) + abs(nw.y - sw.y) + abs(ne.y - se.y)
        + abs(a.y - d.y) + abs(d.y - g.y) + abs(c.y - f.y) + abs(f.y - i.y);
    let sure = (vec2f(along_column, along_row) + 1e-5) * (vec2f(along_column, along_row) + 1e-5);
    var by_row = sure.x / (sure.x + sure.y);
    // Unless the mosaic itself leaves no doubt.
    let plain = abs(here.w - 0.5) * 2.0;
    by_row += (here.w - by_row) * plain * plain * plain;
    let green = sensor_pixel(vec2i(at.x ^ 1, at.y));
    textureStore(output, id.xy,
        vec4f(mix(e.y, e.x, by_row), by_row, here.z, light(green, kind_at(green))));
}

// 3. Smooths the differences along the chosen direction, half way.
@compute @workgroup_size(8, 8)
fn refine(@builtin(global_invocation_id) id: vec3u) {
    if any(vec2i(id.xy) >= scratch_size()) { return; }
    let at = coloured(id);
    let here = scratch(at, 0, 0);
    let row = scratch(at, -2, 0).x + scratch(at, 2, 0).x;
    let column = scratch(at, 0, -2).x + scratch(at, 0, 2).x;
    let smoothed = (4.0 * here.x + mix(column, row, here.y)) / 6.0;
    textureStore(output, id.xy, vec4f(0.5 * (here.x + smoothed), here.yzw));
}

// The two greens of a scratch pixel: filled in at the red or blue pixel, which
// is its value less its difference, and measured at the green one.
fn greens(at: vec2i) -> vec2f {
    let texel = scratch_pixel(at);
    return vec2f(texel.z - texel.x, texel.w);
}

// Five greens of one row around a red or blue pixel, weighted 1 4 6 4 1: the
// filled-in ones and the measured ones apart. Three scratch pixels hold them and
// a sixth that is not wanted, at the `far` end. `like_own` rows have red or blue
// in the same columns as the pixel's own row.
fn five(at: vec2i, far: i32, like_own: bool) -> vec2f {
    let middle = greens(at);
    let whole = greens(at - vec2i(far, 0));
    let part = greens(at + vec2i(far, 0));
    if like_own {
        return vec2f(6.0 * middle.x + whole.x + part.x, 4.0 * (middle.y + whole.y));
    }
    return vec2f(4.0 * (middle.x + whole.x), 6.0 * middle.y + whole.y + part.y);
}

// 4. Filled-in greens can sit a little above or below the measured ones beside
// them, which shows as a chequerboard in bright, even areas. This takes it out,
// but never more than a little: real detail that fine is left alone.
@compute @workgroup_size(8, 8)
fn level_greens(@builtin(global_invocation_id) id: vec3u) {
    if any(vec2i(id.xy) >= scratch_size()) { return; }
    let at = vec2i(id.xy);
    // The green beside the pixel is on its right if the pixel comes first.
    let far = select(-1, 1, (coloured(id).x & 1) == 0);
    let here = scratch_pixel(at);
    // Five by five greens, weighted 1 4 6 4 1 each way.
    let both = five(at + vec2i(0, -2), far, true) + five(at + vec2i(0, 2), far, true)
        + 4.0 * (five(at + vec2i(0, -1), far, false) + five(at + vec2i(0, 1), far, false))
        + 6.0 * five(at, far, true);
    // How much higher the filled-in ones are, and how bright it is there.
    let higher = (both.x - both.y) / 128.0;
    let most = 0.04 * abs(both.x + both.y) / 256.0;
    textureStore(output, id.xy, vec4f(here.x + clamp(higher, -most, most), here.yzw));
}

// 5. All three colours at every pixel.
@compute @workgroup_size(8, 8)
fn colours(@builtin(global_invocation_id) index: vec3u) {
    if any(vec2i(index.xy) >= vec2i(i32(p.size.x), strip.height)) { return; }
    let place = vec2i(index.xy) + MARGIN;
    let c = sensor_pixel(place);
    let colour = colour_at(c);
    let on_green = colour == 1u;
    // The scratch pixel that this one is half of, and the one that holds its
    // other neighbour in the row: three rows of each.
    let at = vec2i(place.x >> 1u, place.y);
    let next = select(1, -1, (place.x & 1) == 0);
    let a = scratch_pixel(at);                   let b = scratch_pixel(at + vec2i(next, 0));
    let above = scratch_pixel(at + vec2i(0, -1)); let above_next = scratch_pixel(at + vec2i(next, -1));
    let below = scratch_pixel(at + vec2i(0, 1));  let below_next = scratch_pixel(at + vec2i(next, 1));

    // On green: the colour beside it comes from the row, the other from the column.
    let value = select(a.z, a.w, on_green);
    let along = value + 0.5 * (a.x + b.x);
    let across = value + 0.5 * (above.x + below.x);
    let red_beside = colour_at(c + vec2i(1, 0)) == 0u;
    let from_green = vec3f(select(across, along, red_beside), value, select(along, across, red_beside));
    // On red or blue: green from the difference, the third colour from the corners.
    let green = value - a.x;
    let third = green + 0.25 * (above.x + below.x + above_next.x + below_next.x);
    let from_red = vec3f(value, green, third);
    let rgb = select(select(from_red.zyx, from_red, colour == 0u), from_green, on_green);

    // Alpha records how close the sensor came to saturating, because a clipped
    // channel makes the colour meaningless. See `neutralise` in tone.wgsl. It
    // looks at the nine pixels around: of each neighbouring scratch pixel only
    // the nearer half is one of them, which is red or blue in this row exactly
    // when the pixel is green.
    let none = -1.0;
    let own_row = max(a.zw, select(vec2f(none, b.w), vec2f(b.z, none), on_green));
    let other_rows = max(max(above.zw, below.zw),
        select(vec2f(max(above_next.z, below_next.z), none),
            vec2f(none, max(above_next.w, below_next.w)), on_green));
    // The four kinds of pixel: red or blue and green of this row, then of the
    // rows above and below.
    let beside = vec2i(1, 0);
    let coloured = c + select(vec2i(0), beside, on_green);
    // The kinds beside, across and above or below differ from this one in one
    // or both of the two bits that number them.
    let kind = u32((coloured.y & 1) * 2 + (coloured.x & 1));
    let parts = vec4f(own_row.x * p.fill[kind], own_row.y * p.fill[kind ^ 1u],
        other_rows.x * p.fill[kind ^ 3u], other_rows.y * p.fill[kind ^ 2u]);
    let saturation = max(max(parts.x, parts.y), max(parts.z, parts.w));
    textureStore(output, vec2i(index.xy) + vec2i(0, strip.top),
        vec4f(max(rgb, vec3f(-0.05)), smoothstep(0.9, 0.99, saturation)));
}
