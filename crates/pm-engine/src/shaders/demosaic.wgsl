// Turns the sensor's one-colour-per-pixel mosaic into white-balanced camera RGB.
//
// `half` merges each 2x2 tile into one pixel. It is quick, needs no guessing,
// and is all that a photo fitted to the screen can show.
// `full` keeps every pixel, using the 5x5 gradient-corrected filters of Malvar,
// He and Cutler (2004).

struct Params {
    black: vec4f,
    scale: vec4f,   // 1 / (white - black)
    wb: vec4f,
    cfa: vec4u,     // colour at each 2x2 position: 0 red, 1 green, 2 blue
    size: vec4u,
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var raw: texture_2d<u32>;
@group(0) @binding(2) var output: texture_storage_2d<rgba16float, write>;

// Mirroring about the edge pixel keeps the Bayer pattern in step.
fn mirror(c: vec2i) -> vec2i {
    let last = vec2i(p.size.xy) - 1;
    let q = abs(c);
    return select(q, 2 * last - q, q > last);
}

fn tile(c: vec2i) -> u32 {
    return u32((c.y & 1) * 2 + (c.x & 1));
}

fn level(c: vec2i) -> f32 {
    let q = mirror(c);
    let i = tile(q);
    return clamp((f32(textureLoad(raw, q, 0).r) - p.black[i]) * p.scale[i], -0.05, 1.0);
}

// Channels clip at different levels once balanced, which tints blown
// highlights. Fade towards neutral as the sensor saturates.
fn finish(rgb: vec3f, saturation: f32) -> vec4f {
    let peak = max(rgb.x, max(rgb.y, rgb.z));
    let neutral = mix(rgb, vec3f(peak), smoothstep(0.9, 0.99, saturation));
    return vec4f(max(neutral, vec3f(-0.05)), 1.0);
}

@compute @workgroup_size(8, 8)
fn half(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= p.size.xy / 2u) { return; }
    var sum = vec3f(0.0);
    var count = vec3f(0.0);
    var saturation = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let value = level(vec2i(id.xy * 2u + vec2u(i & 1u, i >> 1u)));
        saturation = max(saturation, value);
        sum[p.cfa[i]] += value;
        count[p.cfa[i]] += 1.0;
    }
    textureStore(output, id.xy, finish(sum / count * p.wb.rgb, saturation));
}

@compute @workgroup_size(8, 8)
fn full(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= p.size.xy) { return; }
    let c = vec2i(id.xy);

    // 5x5 neighbourhood, balanced so that every colour shares one scale.
    var v: array<f32, 25>;
    var saturation = 0.0;
    for (var y = 0; y < 5; y++) {
        for (var x = 0; x < 5; x++) {
            let at = c + vec2i(x - 2, y - 2);
            let value = level(at);
            if x > 0 && x < 4 && y > 0 && y < 4 { saturation = max(saturation, value); }
            v[y * 5 + x] = value * p.wb[p.cfa[tile(mirror(at))]];
        }
    }

    let here = v[12];
    let near_h = v[11] + v[13];
    let near_v = v[7] + v[17];
    let far_h = v[10] + v[14];
    let far_v = v[2] + v[22];
    let diagonal = v[6] + v[8] + v[16] + v[18];

    let colour = p.cfa[tile(c)];
    var rgb = vec3f(here);
    if colour == 1u {
        let beside = (5.0 * here + 4.0 * near_h - far_h - diagonal + 0.5 * far_v) / 8.0;
        let above = (5.0 * here + 4.0 * near_v - far_v - diagonal + 0.5 * far_h) / 8.0;
        let row_colour = p.cfa[tile(c + vec2i(1, 0))];
        rgb[row_colour] = beside;
        rgb[2u - row_colour] = above;
    } else {
        rgb.y = (4.0 * here + 2.0 * (near_h + near_v) - far_h - far_v) / 8.0;
        rgb[2u - colour] = (6.0 * here + 2.0 * diagonal - 1.5 * (far_h + far_v)) / 8.0;
    }

    textureStore(output, id.xy, finish(rgb, saturation));
}
