// Turns the sensor's one-colour-per-pixel mosaic into white-balanced camera RGB
// at half size, by merging each 2x2 tile into one pixel. It is quick, needs no
// guessing, and is all that a photo fitted to the screen can show. For full size
// see detail.wgsl.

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

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var raw: texture_2d<u32>;
@group(0) @binding(3) var clean: texture_2d<u32>;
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

// A reading, where 1 is white. A sensor often measures beyond that: as far as
// the photo itself shows that it does.
fn level(c: vec2i) -> f32 {
    let q = mirror(c);
    let i = tile(q);
    var value = f32(textureLoad(raw, q, 0).r);
    if p.clean.x > 0.0 {
        value = mix(value, f32(textureLoad(clean, q, 0).r), p.clean.x);
    }
    return clamp((value - p.black[i]) * p.scale[i], -0.05, p.full[i]);
}

// Alpha records how close the sensor came to saturating, because a clipped
// channel makes the colour meaningless. See `neutralise` in tone.wgsl.
fn finish(rgb: vec3f, saturation: f32) -> vec4f {
    return vec4f(max(rgb, vec3f(-0.05)), smoothstep(0.9, 0.99, saturation));
}

@compute @workgroup_size(8, 8)
fn half(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= p.size.xy / 2u) { return; }
    var sum = vec3f(0.0);
    var count = vec3f(0.0);
    var saturation = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let value = level(vec2i(id.xy * 2u + vec2u(i & 1u, i >> 1u)));
        saturation = max(saturation, value / p.full[i]);
        // Not `sum[p.cfa[i]]`: the shader compiler of Windows refuses to write there.
        let here = select(vec3f(0.0), vec3f(1.0), vec3u(0u, 1u, 2u) == vec3u(p.cfa[i]));
        sum += here * value;
        count += here;
    }
    textureStore(output, id.xy, finish(sum / count * p.wb.rgb, saturation));
}
