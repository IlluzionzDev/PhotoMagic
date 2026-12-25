// Fills in the sensor's one-colour-per-pixel mosaic at full resolution.
//
// Written from D. Menon, S. Andriani and G. Calvagno, "Demosaicing With
// Directional Filtering and a posteriori Decision", IEEE Transactions on Image
// Processing 16(1), 2007. Green is guessed twice, along the row and along the
// column, and whichever guess leaves smoother colour wins. Red and blue follow
// from their difference to green, which changes slowly even across edges.
//
// Unlike the paper, the two guesses are blended by how sure the choice is, which
// avoids maze patterns in flat, noisy areas.
//
// The photo is worked on in strips to save memory. Each scratch pixel holds what
// belongs to one sensor pixel; `MARGIN` extra pixels surround the strip.

struct Params {
    black: vec4f,
    scale: vec4f,   // 1 / (white - black)
    wb: vec4f,
    cfa: vec4u,     // colour at each 2x2 position: 0 red, 1 green, 2 blue
    size: vec4u,
    clean: vec4f,   // how much of the samples without noise to use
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

/// Sensor reading from 0 to 1.
fn level(c: vec2i) -> f32 {
    let q = mirror(c);
    let i = (q.y & 1) * 2 + (q.x & 1);
    var value = f32(textureLoad(raw, q, 0).r);
    if p.clean.x > 0.0 {
        value = mix(value, f32(textureLoad(clean, q, 0).r), p.clean.x);
    }
    return clamp((value - p.black[i]) * p.scale[i], -0.05, 1.0);
}

fn sensor_pixel(id: vec3u) -> vec2i {
    return vec2i(id.xy) + vec2i(-MARGIN, strip.top - MARGIN);
}

fn outside(id: vec3u) -> bool {
    return any(vec2i(id.xy) >= vec2i(i32(p.size.x), strip.height) + 2 * MARGIN);
}

fn scratch(id: vec3u, dx: i32, dy: i32) -> vec4f {
    let last = vec2i(i32(p.size.x), strip.height) + 2 * MARGIN - 1;
    return textureLoad(input, clamp(vec2i(id.xy) + vec2i(dx, dy), vec2i(0), last), 0);
}

// 1. How far red or blue is from each guess at green. Stores the difference along
// the row and column, the balanced value, and the sensor reading.
@compute @workgroup_size(8, 8)
fn differences(@builtin(global_invocation_id) id: vec3u) {
    if outside(id) { return; }
    let c = sensor_pixel(id);
    let colour = colour_at(c);
    let reading = level(c);
    let own = p.wb[colour];
    let value = reading * own;
    let green = p.wb.y;
    let row = green * (level(c - vec2i(1, 0)) + level(c + vec2i(1, 0)));
    let column = green * (level(c - vec2i(0, 1)) + level(c + vec2i(0, 1)));
    let far_row = own * (level(c - vec2i(2, 0)) + level(c + vec2i(2, 0)));
    let far_column = own * (level(c - vec2i(0, 2)) + level(c + vec2i(0, 2)));
    let guess = 0.5 * vec2f(row, column)
        + 0.25 * (2.0 * value - vec2f(far_row, far_column));
    let difference = select(value - guess, vec2f(0.0), colour == 1u);
    textureStore(output, id.xy, vec4f(difference, value, reading));
}

// 2. Which guess to trust. Stores the chosen difference and how much of it came
// from the row.
@compute @workgroup_size(8, 8)
fn choose(@builtin(global_invocation_id) id: vec3u) {
    if outside(id) { return; }
    let here = scratch(id, 0, 0);
    let is_green = colour_at(sensor_pixel(id)) == 1u;
    // d[row][column] at distances of -2, 0 and 2, then the four diagonals.
    let a = scratch(id, -2, -2).xy; let b = scratch(id, 0, -2).xy; let c = scratch(id, 2, -2).xy;
    let d = scratch(id, -2, 0).xy;  let e = here.xy;               let f = scratch(id, 2, 0).xy;
    let g = scratch(id, -2, 2).xy;  let h = scratch(id, 0, 2).xy;  let i = scratch(id, 2, 2).xy;
    let ne = scratch(id, 1, -1).xy; let nw = scratch(id, -1, -1).xy;
    let se = scratch(id, 1, 1).xy;  let sw = scratch(id, -1, 1).xy;
    let along_row = 3.0 * (abs(d.x - e.x) + abs(e.x - f.x)) + abs(nw.x - ne.x) + abs(sw.x - se.x)
        + abs(a.x - b.x) + abs(b.x - c.x) + abs(g.x - h.x) + abs(h.x - i.x);
    let along_column = 3.0 * (abs(b.y - e.y) + abs(e.y - h.y)) + abs(nw.y - sw.y) + abs(ne.y - se.y)
        + abs(a.y - d.y) + abs(d.y - g.y) + abs(c.y - f.y) + abs(f.y - i.y);
    let sure = pow(vec2f(along_column, along_row) + 1e-5, vec2f(4.0));
    let by_row = sure.x / (sure.x + sure.y);
    textureStore(output, id.xy, select(vec4f(mix(e.y, e.x, by_row), by_row, here.zw), vec4f(0.0, 0.0, here.zw), is_green));
}

// 3. Smooths the differences along the chosen direction.
@compute @workgroup_size(8, 8)
fn refine(@builtin(global_invocation_id) id: vec3u) {
    if outside(id) { return; }
    let here = scratch(id, 0, 0);
    let row = scratch(id, -2, 0).x + scratch(id, 2, 0).x;
    let column = scratch(id, 0, -2).x + scratch(id, 0, 2).x;
    let smoothed = (4.0 * here.x + mix(column, row, here.y)) / 6.0;
    let is_green = colour_at(sensor_pixel(id)) == 1u;
    textureStore(output, id.xy, vec4f(select(smoothed, here.x, is_green), here.yzw));
}

// 4. All three colours at every pixel.
@compute @workgroup_size(8, 8)
fn colours(@builtin(global_invocation_id) index: vec3u) {
    if any(vec2i(index.xy) >= vec2i(i32(p.size.x), strip.height)) { return; }
    let id = index + vec3u(u32(MARGIN), u32(MARGIN), 0u);
    let c = sensor_pixel(id);
    let colour = colour_at(c);
    let here = scratch(id, 0, 0);
    let n = scratch(id, 0, -1);  let s = scratch(id, 0, 1);
    let w = scratch(id, -1, 0);  let e = scratch(id, 1, 0);
    let nw = scratch(id, -1, -1); let ne = scratch(id, 1, -1);
    let sw = scratch(id, -1, 1);  let se = scratch(id, 1, 1);

    // On green: the colour beside it comes from the row, the other from the column.
    let along = here.z + 0.5 * (w.x + e.x);
    let across = here.z + 0.5 * (n.x + s.x);
    let red_beside = colour_at(c + vec2i(1, 0)) == 0u;
    let on_green = vec3f(select(across, along, red_beside), here.z, select(along, across, red_beside));
    // On red or blue: green from the difference, the third colour from the corners.
    let row = scratch(id, -2, 0).x + scratch(id, 2, 0).x;
    let column = scratch(id, 0, -2).x + scratch(id, 0, 2).x;
    let third = here.z + 0.25 * (nw.x + ne.x + sw.x + se.x)
        - 0.25 * (2.0 * here.x + mix(column, row, here.y));
    let on_red = vec3f(here.z, here.z - here.x, third);
    let rgb = select(select(on_red.zyx, on_red, colour == 0u), on_green, colour == 1u);

    // Alpha records how close the sensor came to saturating, because a clipped
    // channel makes the colour meaningless. See `neutralise` in tone.wgsl.
    let saturation = max(here.w, max(max(max(n.w, s.w), max(w.w, e.w)),
        max(max(nw.w, ne.w), max(sw.w, se.w))));
    textureStore(output, vec2i(index.xy) + vec2i(0, strip.top),
        vec4f(max(rgb, vec3f(-0.05)), smoothstep(0.9, 0.99, saturation)));
}
