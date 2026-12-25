// The last touches: defringing, sharpening, vignette and grain, then the
// colours of the screen or file.

struct Params {
    look_to_display: mat3x3f,
    luma: vec4f,
    area: vec4f,            // the picture in output pixels: left, top, right, bottom
    blank: vec4f,           // shown where the picture has no photo
    sharpen: vec4f,         // amount, spread in output pixels, detail, masking
    purple: vec4f,          // amount, then the range of hues in radians
    green: vec4f,
    vignette: vec4f,        // amount, midpoint, roundness, feather
    grain: vec4f,           // amount, size in output pixels, roughness, zoom
    overlay: vec4f,         // the colour and strength of a mask; 0 = white on black
    ease: vec4f,            // how gently colours come inside the screen's primaries, 1 = do
    vignette_highlights: f32,
    show: u32,              // 1 = where sharpening applies, 2 = a mask on top
    width: u32,
    flags: u32,             // 1 = sharpen, 2 = defringe, 4 = convert colours, 8 = dust
    sharper: f32,           // how much masks can sharpen, or 0 if none do
    limit: f32,             // how much dust has to stand out
    mask: u32,              // which one to show
    peak: f32,              // the brightest there can be; 1 is white
    offset: vec2i,          // where this part begins in the whole view
    extent: vec2u,          // how much is drawn; the textures can be larger
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var photo: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> blurred: array<f32>;
@group(0) @binding(3) var output: texture_storage_2d<rgba16float, write>;

// The pixels to work out. The others already hold what they should.
struct Region {
    start: vec2u,
    end: vec2u,
    keep: vec4u,        // only noise reduction has a use for this
}
@group(0) @binding(30) var<uniform> region: Region;

fn encode(x: vec3f) -> vec3f {
    let high = 1.055 * pow(max(x, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055;
    return select(high, x * 12.92, x <= vec3f(0.0031308));
}
fn decode(x: vec3f) -> vec3f {
    return select(pow((max(x, vec3f(0.0)) + 0.055) / 1.055, vec3f(2.4)), x / 12.92,
        x <= vec3f(0.04045));
}

fn luma_at(at: vec2i, last: vec2i) -> f32 {
    return dot(textureLoad(photo, clamp(at, vec2i(0), last), 0).rgb, p.luma.xyz);
}

fn reach() -> i32 {
    return min(i32(ceil(p.sharpen.y * 2.5)), 24);
}

fn bell(offset: i32) -> f32 {
    let x = f32(offset) / p.sharpen.y;
    return exp(-0.5 * x * x);
}

// The same for one, two and three pixels away, or nothing for those that are
// out of reach.
fn bells(far: i32) -> vec3f {
    let x = vec3f(1.0, 2.0, 3.0) / p.sharpen.y;
    return select(vec3f(0.0), exp(-0.5 * x * x), vec3i(far) >= vec3i(1, 2, 3));
}

// Blurs brightness from side to side. `main` does the other direction.
@compute @workgroup_size(8, 8)
fn blur(@builtin(global_invocation_id) id: vec3u) {
    let px = id.xy + region.start;
    if any(px >= region.end) { return; }
    let last = vec2i(p.extent) - 1;
    var sum = 0.0;
    var weight = 0.0;
    let far = reach();
    let at = vec2i(px);
    if far <= 3 {
        // Nearly always. Written out, as a loop takes a graphics card far longer.
        let w = bells(far);
        let middle = bell(0);
        sum += luma_at(at + vec2i(-3, 0), last) * w.z;
        sum += luma_at(at + vec2i(-2, 0), last) * w.y;
        sum += luma_at(at + vec2i(-1, 0), last) * w.x;
        sum += luma_at(at, last) * middle;
        sum += luma_at(at + vec2i(1, 0), last) * w.x;
        sum += luma_at(at + vec2i(2, 0), last) * w.y;
        sum += luma_at(at + vec2i(3, 0), last) * w.z;
        weight = w.z + w.y + w.x + middle + w.x + w.y + w.z;
    } else {
        for (var i = -far; i <= far; i++) {
            let w = bell(i);
            sum += luma_at(at + vec2i(i, 0), last) * w;
            weight += w;
        }
    }
    blurred[px.y * p.width + px.x] = sum / weight;
}

fn blurred_at(x: i32, y: i32, last: vec2i) -> f32 {
    return blurred[u32(clamp(y, 0, last.y)) * p.width + u32(x)];
}

// How much brighter than its surroundings a pixel is.
fn stands_out(rgb: vec3f, id: vec2i, last: vec2i) -> f32 {
    var sum = 0.0;
    var weight = 0.0;
    let far = reach();
    if far <= 3 {
        let w = bells(far);
        let middle = bell(0);
        sum += blurred_at(id.x, id.y - 3, last) * w.z;
        sum += blurred_at(id.x, id.y - 2, last) * w.y;
        sum += blurred_at(id.x, id.y - 1, last) * w.x;
        sum += blurred_at(id.x, id.y, last) * middle;
        sum += blurred_at(id.x, id.y + 1, last) * w.x;
        sum += blurred_at(id.x, id.y + 2, last) * w.y;
        sum += blurred_at(id.x, id.y + 3, last) * w.z;
        weight = w.z + w.y + w.x + middle + w.x + w.y + w.z;
    } else {
        for (var i = -far; i <= far; i++) {
            let w = bell(i);
            sum += blurred_at(id.x, id.y + i, last) * w;
            weight += w;
        }
    }
    return dot(rgb, p.luma.xyz) - sum / weight;
}

// `more` is what masks add.
fn sharpened(rgb: vec3f, more: f32, id: vec2i, last: vec2i) -> vec3f {
    var detail = stands_out(rgb, id, last);
    var amount = p.sharpen.x;
    amount += more * p.sharper;
    // Less than no sharpening softens.
    if amount < 0.0 { return rgb + detail * max(amount, -1.0); }
    // Low "detail" holds back strong edges, which prevents halos.
    detail /= 1.0 + abs(detail) * mix(28.0, 3.0, p.sharpen.z);

    var mask = 1.0;
    if p.sharpen.w > 0.0 {
        // The eight around it, each read once.
        let a = luma_at(id + vec2i(-1, -1), last);
        let b = luma_at(id + vec2i(0, -1), last);
        let c = luma_at(id + vec2i(1, -1), last);
        let d = luma_at(id + vec2i(-1, 0), last);
        let e = luma_at(id + vec2i(1, 0), last);
        let f = luma_at(id + vec2i(-1, 1), last);
        let g = luma_at(id + vec2i(0, 1), last);
        let h = luma_at(id + vec2i(1, 1), last);
        var gradient = vec2f(0.0);
        gradient += vec2f(c - a, f - a) * 1.0;
        gradient += vec2f(e - d, g - b) * 2.0;
        gradient += vec2f(h - f, h - c) * 1.0;
        let limit = p.sharpen.w * p.sharpen.w * 0.30;
        mask = smoothstep(limit * 0.4, limit, length(gradient) / 4.0);
    }
    if p.show == 1u { return vec3f(mask); }
    return rgb + detail * amount * mask;
}

// Coloured edges around bright things: less colour where the hue matches and
// brightness changes quickly.
fn defringed(rgb: vec3f, id: vec2i, last: vec2i) -> vec3f {
    let y = dot(rgb, p.luma.xyz);
    let hue = atan2(0.866 * (rgb.y - rgb.z), rgb.x - 0.5 * (rgb.y + rgb.z));
    let turn = select(hue, hue + 6.2831853, hue < 0.0);
    let inside = vec2f(
        smoothstep(p.purple.y - 0.2, p.purple.y, turn) * (1.0 - smoothstep(p.purple.z, p.purple.z + 0.2, turn)),
        smoothstep(p.green.y - 0.2, p.green.y, turn) * (1.0 - smoothstep(p.green.z, p.green.z + 0.2, turn)));
    let strength = dot(inside, vec2f(p.purple.x, p.green.x));
    if strength <= 0.0 { return rgb; }
    var low = y;
    var high = y;
    // Eight places in a ring around it.
    let ring = array(vec2i(3, 0), vec2i(2, 2), vec2i(0, 3), vec2i(-2, 2),
        vec2i(-3, 0), vec2i(-2, -2), vec2i(0, -3), vec2i(2, -2));
    let first = vec4f(luma_at(id + ring[0], last), luma_at(id + ring[1], last),
        luma_at(id + ring[2], last), luma_at(id + ring[3], last));
    let second = vec4f(luma_at(id + ring[4], last), luma_at(id + ring[5], last),
        luma_at(id + ring[6], last), luma_at(id + ring[7], last));
    let lowest = min(first, second);
    let highest = max(first, second);
    low = min(low, min(min(lowest.x, lowest.y), min(lowest.z, lowest.w)));
    high = max(high, max(max(highest.x, highest.y), max(highest.z, highest.w)));
    let edge = smoothstep(0.08, 0.35, high - low);
    return mix(rgb, vec3f(y), clamp(strength * edge, 0.0, 1.0));
}

fn vignetted(rgb: vec3f, place: vec2f) -> vec3f {
    let size = p.area.zw - p.area.xy;
    // From an ellipse that follows the frame towards a circle, or a rectangle.
    var q = abs(place * 2.0 - 1.0);
    let round_amount = p.vignette.z;
    let longest = max(size.x, size.y);
    q *= mix(vec2f(1.0), size / longest * sqrt(2.0) / length(size / longest), max(round_amount, 0.0));
    let power = mix(2.0, 6.0, max(-round_amount, 0.0));
    let d = pow(pow(q.x, power) + pow(q.y, power), 1.0 / power) / pow(2.0, 1.0 / power);
    let middle = mix(0.15, 1.05, p.vignette.y);
    let soft = mix(0.02, 0.75, p.vignette.w);
    let w = smoothstep(middle - soft, middle + soft, d);
    let amount = p.vignette.x;
    if amount > 0.0 { return mix(rgb, max(rgb, vec3f(1.0)), amount * w * 0.85); }
    let y = dot(rgb, p.luma.xyz);
    let spared = p.vignette_highlights * smoothstep(0.55, 0.95, y);
    return rgb * (1.0 + amount * 0.9 * w * (1.0 - spared));
}

// PCG hash (Jarzynski and Olano, 2020).
fn random(cell: vec2i, layer: u32) -> f32 {
    var x = vec3u(vec2u(cell + 65536), layer) * 1664525u + 1013904223u;
    x.x += x.y * x.z; x.y += x.z * x.x; x.z += x.x * x.y;
    x ^= x >> vec3u(16u);
    x.x += x.y * x.z;
    return f32(x.x) / 4294967295.0 * 2.0 - 1.0;
}

fn smooth_noise(at: vec2f, layer: u32) -> f32 {
    let cell = floor(at);
    let f = at - cell;
    let w = f * f * (3.0 - 2.0 * f);
    let c = vec2i(cell);
    return mix(
        mix(random(c, layer), random(c + vec2i(1, 0), layer), w.x),
        mix(random(c + vec2i(0, 1), layer), random(c + vec2i(1, 1), layer), w.x), w.y);
}

fn grained(rgb: vec3f, pixel: vec2f) -> vec3f {
    // Tied to the picture rather than the screen, so it stays put when panning
    // and comes out the same in the exported file.
    let at = (pixel - p.area.xy) / p.grain.y;
    var n = smooth_noise(at, 1u) + mix(0.2, 1.0, p.grain.z) * smooth_noise(at * 2.17 + 19.0, 2u);
    n /= 1.0 + 0.5 * p.grain.z;
    let y = min(dot(rgb, p.luma.xyz), 1.0);
    let room = mix(0.35, 1.0, 4.0 * y * (1.0 - y));
    // Grain finer than a screen pixel averages out.
    let visible = min(p.grain.y, 1.0);
    return rgb + n * p.grain.x * 0.16 * room * visible;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let px = id.xy + region.start;
    if any(px >= region.end) { return; }
    let pixel = vec2f(vec2i(px) + p.offset) + 0.5;
    if any(pixel < p.area.xy) || any(pixel > p.area.zw) {
        textureStore(output, px, vec4f(0.0));
        return;
    }
    let texel = textureLoad(photo, px, 0);
    if texel.a == 0.0 {
        textureStore(output, px, p.blank);
        return;
    }
    let last = vec2i(p.extent) - 1;
    var rgb = texel.rgb;
    if (p.flags & 8u) != 0u {
        let far = abs(stands_out(rgb, vec2i(px), last));
        textureStore(output, px, vec4f(vec3f(smoothstep(p.limit, p.limit * 2.0, far)), 1.0));
        return;
    }
    if (p.flags & 2u) != 0u { rgb = defringed(rgb, vec2i(px), last); }
    if (p.flags & 1u) != 0u { rgb = sharpened(rgb, (texel.a - 1.0) * 4.0, vec2i(px), last); }
    if p.show == 1u {
        let shown = select(vec3f(1.0), rgb, (p.flags & 1u) != 0u);
        textureStore(output, px, vec4f(shown, 1.0));
        return;
    }
    if p.vignette.x != 0.0 {
        rgb = vignetted(rgb, (pixel - p.area.xy) / (p.area.zw - p.area.xy));
    }
    if p.grain.x > 0.0 { rgb = grained(rgb, pixel); }
    rgb = clamp(rgb, vec3f(0.0), vec3f(p.peak));
    if (p.flags & 4u) != 0u {
        var light = p.look_to_display * decode(rgb);
        if p.ease.w == 1.0 { light = eased_each(light, p.ease.xyz); }
        rgb = clamp(encode(light), vec3f(0.0), vec3f(p.peak));
    }
    if p.show == 2u {
        let cover = cover_of(p.mask, px);
        rgb = select(mix(rgb, p.overlay.rgb, p.overlay.w * cover), vec3f(cover), p.overlay.w == 0.0);
    }
    textureStore(output, px, vec4f(rgb, 1.0));
}
