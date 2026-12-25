// Every adjustment that looks at one pixel at a time, merged into one pass.
//
// It works in three spaces in turn: linear light (white balance, haze,
// exposure, colour mixing), then a film-like curve into Display P3, and finally
// the encoded picture (profile, curves, colour grading). The colours of the
// screen or file only come in after this, so both always show the same edit.

struct Params {
    camera_to_work: mat3x3f,
    work_to_look: mat3x3f,
    work_to_lms: mat3x3f,
    lms_to_work: mat3x3f,
    look_to_lut: mat3x3f,
    lut_to_look: mat3x3f,
    luma_camera: vec4f,
    luma_work: vec4f,
    luma_look: vec4f,
    balance: vec4f,         // relative white balance gains
    haze: vec4f,            // its colour, and how much to remove
    light: vec4f,           // exposure (stops), contrast, highlights, shadows
    ends: vec4f,            // whites, blacks, clarity
    colour: vec4f,          // vibrance, saturation, 1 = black and white, points
    profile: vec4f,         // 0 none 1 LUT 2 camera 3 grey LUT, amount, LUT encoding, 1 = own curve
    hue_table: vec4f,       // hues, saturations, values, 1 = values are encoded
    look_table: vec4f,
    // Hue shift in radians, saturation, brightness and grey level in stops.
    mixer: array<vec4f, 8>,
    // Hue, vividness, lightness, reach; then the three shifts.
    points: array<array<vec4f, 2>, 8>,
    // A tint with no brightness of its own, and a brightness.
    grades: array<vec4f, 4>,
    grading: vec4f,         // centre of shadows, of highlights, softness, 1 = on
    shadow_tint: f32,
    probe: u32,             // 1 = report the colour for picking instead
    headroom: f32,          // stops above white that highlights may reach
    ease: f32,              // how gently colours come inside the look's primaries, or 0
}

@group(0) @binding(0) var<uniform> p: Params;
// Red, green and blue curves, and a camera profile's own curve.
@group(0) @binding(1) var<storage, read> curves: array<vec4f, 256>;
@group(0) @binding(2) var photo: texture_2d<f32>;
@group(0) @binding(3) var local: texture_2d<f32>;
@group(0) @binding(5) var around: sampler;      // repeats, for hue
@group(0) @binding(6) var lut: texture_3d<f32>;
@group(0) @binding(7) var hue_map: texture_3d<f32>;
@group(0) @binding(8) var look_map: texture_3d<f32>;
@group(0) @binding(9) var output: texture_storage_2d<rgba16float, write>;

// The pixels to work out. The others already hold what they should.
struct Region {
    start: vec2u,
    end: vec2u,
    keep: vec4u,        // only noise reduction has a use for this
}
@group(0) @binding(30) var<uniform> region: Region;

const MIDDLE_GREY = 0.18;
const BASE_EXPOSURE = 0.85;  // stops; with the contrast, fitted to the camera's own JPEGs
const BASE_CONTRAST = 1.6;
const HEADROOM = 1.0;        // stops above sensor saturation that reach white
const PI = 3.14159265;

fn encode(x: vec3f) -> vec3f {
    let high = 1.055 * pow(max(x, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055;
    return select(high, x * 12.92, x <= vec3f(0.0031308));
}
fn decode(x: vec3f) -> vec3f {
    return select(pow((max(x, vec3f(0.0)) + 0.055) / 1.055, vec3f(2.4)), x / 12.92,
        x <= vec3f(0.04045));
}

// Channels clip at different levels once balanced, which would tint blown
// highlights. Fade them to white instead.
fn neutralise(rgb: vec3f, clipped: f32) -> vec3f {
    let peak = max(rgb.x, max(rgb.y, rgb.z));
    return mix(rgb, vec3f(peak), clamp(clipped, 0.0, 1.0));
}

// Haze adds its own light and hides some of the scene's (Koschmieder's law).
fn dehaze(camera: vec3f, amount: f32, remove: f32) -> vec3f {
    if remove >= 0.0 {
        let through = max(1.0 - 0.95 * remove * amount, 0.12);
        return max((camera - p.haze.rgb) / through + p.haze.rgb, camera * 0.02);
    }
    let through = 1.0 + 0.6 * remove;
    return mix(p.haze.rgb, camera, through);
}

// ---- Hue tables of camera profiles (DNG specification, chapter 6)

fn to_hsv(c: vec3f) -> vec3f {
    let top = max(c.x, max(c.y, c.z));
    let gap = top - min(c.x, min(c.y, c.z));
    if gap <= 1e-9 || top <= 0.0 { return vec3f(0.0, 0.0, top); }
    var h: f32;
    if c.x == top {
        h = (c.y - c.z) / gap;
        if h < 0.0 { h += 6.0; }
    } else if c.y == top {
        h = 2.0 + (c.z - c.x) / gap;
    } else {
        h = 4.0 + (c.x - c.y) / gap;
    }
    return vec3f(h, gap / top, top);
}

fn from_hsv(c: vec3f) -> vec3f {
    let h = c.x - 6.0 * floor(c.x / 6.0);
    let ramp = clamp(abs(vec3f(h - 3.0, h - 2.0, h - 4.0)) * vec3f(1.0, -1.0, -1.0)
        + vec3f(-1.0, 2.0, 2.0), vec3f(0.0), vec3f(1.0));
    return c.z * mix(vec3f(1.0), ramp, c.y);
}

fn apply_table(rgb: vec3f, map: texture_3d<f32>, size: vec4f) -> vec3f {
    if size.x == 0.0 { return rgb; }
    var hsv = to_hsv(max(rgb, vec3f(0.0)));
    var value = clamp(hsv.z, 0.0, 1.0);
    if size.w == 1.0 { value = encode(vec3f(value)).x; }
    let at = vec3f(
        (hsv.x / 6.0 * size.x + 0.5) / size.x,
        (clamp(hsv.y, 0.0, 1.0) * (size.y - 1.0) + 0.5) / size.y,
        (value * (size.z - 1.0) + 0.5) / size.z);
    let change = textureSampleLevel(map, around, at, 0.0).xyz;
    hsv.x += change.x / 60.0;
    hsv.y = clamp(hsv.y * change.y, 0.0, 1.0);
    hsv.z *= change.z;
    return from_hsv(hsv);
}

// ---- Colour mixing, in Oklab (Ottosson, 2020)

fn to_lab(rgb: vec3f) -> vec3f {
    let lms = p.work_to_lms * rgb;
    let c = sign(lms) * pow(abs(lms), vec3f(1.0 / 3.0));
    return vec3f(
        dot(c, vec3f(0.2104542553, 0.7936177850, -0.0040720468)),
        dot(c, vec3f(1.9779984951, -2.4285922050, 0.4505937099)),
        dot(c, vec3f(0.0259040371, 0.7827717662, -0.8086757660)));
}

fn from_lab(lab: vec3f) -> vec3f {
    let c = vec3f(
        dot(lab, vec3f(1.0, 0.3963377774, 0.2158037573)),
        dot(lab, vec3f(1.0, -0.1055613458, -0.0638541728)),
        dot(lab, vec3f(1.0, -0.0894841775, -1.2914855480)));
    return p.lms_to_work * (c * c * c);
}

// Where each colour of the mixer sits, in radians. The last repeats the first.
const CENTRES = array<f32, 9>(
    0.4363, 0.9948, 1.7977, 2.4784, 3.4034, 4.5379, 5.2709, 5.9865, 6.7195);

fn mixer_at(hue: f32) -> vec4f {
    var h = hue;
    if h < CENTRES[0] { h += 2.0 * PI; }
    // How many of the centres it has passed. Counting them takes no loop, which a
    // graphics card would go through one step at a time.
    let passed = vec4f(h) >= vec4f(CENTRES[1], CENTRES[2], CENTRES[3], CENTRES[4]);
    let more = vec4f(h) >= vec4f(CENTRES[5], CENTRES[6], CENTRES[7], CENTRES[8]);
    let i = dot(vec4u(passed), vec4u(1u)) + dot(vec4u(more), vec4u(1u));
    if i == 8u { return p.mixer[0]; }
    let t = smoothstep(CENTRES[i], CENTRES[i + 1u], h);
    return mix(p.mixer[i], p.mixer[(i + 1u) % 8u], t);
}

fn angle_between(a: f32, b: f32) -> f32 {
    let d = a - b + 3.0 * PI;
    return d - 2.0 * PI * floor(d / (2.0 * PI)) - PI;
}

// `turned` is a change of hue that a mask asks for.
fn mix_colours(rgb: vec3f, turned: f32) -> vec3f {
    var lab = to_lab(rgb);
    var chroma = length(lab.yz);
    var hue = atan2(lab.z, lab.y);
    if hue < 0.0 { hue += 2.0 * PI; }
    let vivid = chroma / max(lab.x, 1e-3);
    // Greys have no real hue, so nothing may depend on it.
    let certain = smoothstep(0.01, 0.10, vivid);

    let change = mixer_at(hue);
    var turn = change.x + turned;
    var scale = 1.0 + change.y;
    var stops = change.z * certain;
    for (var i = 0; i < i32(p.colour.w); i++) {
        let picked = p.points[i][0];
        let shift = p.points[i][1];
        let reach = vec3f(mix(0.10, 1.10, picked.w), mix(0.03, 0.30, picked.w), mix(0.08, 0.80, picked.w));
        let sure = clamp(min(vivid, picked.y) / 0.06, 0.0, 1.0);
        let off = vec3f(angle_between(hue, picked.x) * sure, vivid - picked.y, lab.x - picked.z) / reach;
        let near = 1.0 - smoothstep(0.35, 1.0, length(off));
        turn += shift.x * near;
        scale *= 1.0 + shift.y * near;
        stops += shift.z * near;
    }
    if p.colour.z == 1.0 {
        stops += change.w * certain;
        scale = 0.0;
    }
    hue += turn;
    chroma *= max(scale, 0.0);
    // Oklab is a cube root, so a stop of light is a third of one here.
    return from_lab(vec3f(lab.x, chroma * cos(hue), chroma * sin(hue)) * exp2(stops / 3.0));
}

// ---- Tone

fn shoulder(x: vec3f, contrast: f32) -> vec3f {
    let k = pow(MIDDLE_GREY, contrast) * (1.0 / MIDDLE_GREY - 1.0);
    let y = pow(max(x, vec3f(0.0)), vec3f(contrast));
    return y / (y + k);
}

// How many stops brighter than white a highlight shines, where the screen can.
// It starts where the shoulder begins to press highlights together, gives back
// some of what that takes away, and never quite reaches the limit.
fn shine(light: f32, contrast: f32) -> f32 {
    let k = pow(MIDDLE_GREY, contrast) * (1.0 / MIDDLE_GREY - 1.0);
    let pressed = log2(1.0 + pow(max(light, 0.0), contrast) / k);
    let over = max(pressed - 1.0, 0.0);
    let begun = over * over / (over + 1.0);
    return p.headroom * (1.0 - exp(-begun / p.headroom));
}

fn own_curve(x: f32) -> f32 {
    // Evenly spaced in square roots, to be accurate in the shadows.
    let at = sqrt(clamp(x, 0.0, 1.0)) * 255.0;
    let i = min(u32(at), 254u);
    return mix(curves[i].w, curves[i + 1u].w, at - f32(i));
}

// A camera profile's curve. The middle channel keeps its place between the
// others, so hues do not shift.
fn camera_tone(rgb: vec3f, contrast: f32) -> vec3f {
    let pushed = MIDDLE_GREY * pow(max(rgb, vec3f(0.0)) / MIDDLE_GREY, vec3f(contrast));
    let c = clamp(pushed, vec3f(0.0), vec3f(1.0));
    let top = max(c.x, max(c.y, c.z));
    let bottom = min(c.x, min(c.y, c.z));
    let high = own_curve(top);
    let low = own_curve(bottom);
    return low + (c - bottom) * ((high - low) / max(top - bottom, 1e-6));
}

fn lut_encode(x: vec3f) -> vec3f {
    let c = clamp(x, vec3f(0.0), vec3f(1.0));
    if p.profile.z == 0.0 { return c; }
    if p.profile.z == 1.0 { return encode(c); }
    return pow(c, vec3f(1.0 / p.profile.z));
}
fn lut_decode(x: vec3f) -> vec3f {
    if p.profile.z == 0.0 { return x; }
    if p.profile.z == 1.0 { return decode(x); }
    return pow(max(x, vec3f(0.0)), vec3f(p.profile.z));
}

// What the table holds for a colour between its entries. Of the eight entries
// around the colour, the four are used that lie on the way from the lowest to
// the highest along the edges, taking first the direction in which the colour
// is furthest along. A grey is then made of the two greys beside it and nothing
// else: mixing all eight gives greys between the entries a tint that comes and
// goes from one entry to the next, in any table that does more than a curve
// for each of red, green and blue. The graphics card's own mixing also counts
// in steps of a 256th of the way between two entries, and this does not.
fn lut_at(colour: vec3f) -> vec3f {
    // A table has two entries a side or more, so there is always a cell.
    let cells = vec3i(textureDimensions(lut)) - 1;
    let at = colour * vec3f(cells);
    let low = min(vec3i(at), cells - 1);
    let part = at - vec3f(low);
    let ahead = step(part.yzx, part.xyz);
    let behind = 1.0 - ahead;
    // One step along the direction that is furthest along, and then also along
    // the one that comes second.
    let first = vec3i(min(ahead, behind.zxy));
    let second = vec3i(max(ahead, behind.zxy));
    let most = max(part.x, max(part.y, part.z));
    let least = min(part.x, min(part.y, part.z));
    let middle = part.x + part.y + part.z - most - least;
    return textureLoad(lut, low, 0).rgb * (1.0 - most)
        + textureLoad(lut, low + first, 0).rgb * (most - middle)
        + textureLoad(lut, low + second, 0).rgb * (middle - least)
        + textureLoad(lut, low + 1, 0).rgb * least;
}

fn apply_lut(rgb: vec3f) -> vec3f {
    let before_lut = lut_encode(p.look_to_lut * decode(rgb));
    let to = lut_at(before_lut);
    // Only the change is applied, so colours outside the table's reach survive.
    let before = encode(clamp(p.lut_to_look * lut_decode(before_lut), vec3f(0.0), vec3f(1.0)));
    let after = encode(clamp(p.lut_to_look * lut_decode(to), vec3f(0.0), vec3f(1.0)));
    var changed = rgb + (after - before) * p.profile.y;
    // But black and white should not leave any colour behind.
    if p.profile.x == 3.0 { changed -= (rgb - before) * min(p.profile.y, 1.0); }
    return clamp(changed, vec3f(0.0), vec3f(1.0));
}

fn curve_at(x: f32, channel: u32) -> f32 {
    let at = clamp(x, 0.0, 1.0) * 255.0;
    let i = min(u32(at), 254u);
    return mix(curves[i][channel], curves[i + 1u][channel], at - f32(i));
}

fn grade(rgb: vec3f) -> vec3f {
    let y = dot(rgb, p.luma_look.xyz);
    let soft = p.grading.z;
    let shadows = 1.0 - smoothstep(p.grading.x - soft, p.grading.x + soft, y);
    let highlights = smoothstep(p.grading.y - soft, p.grading.y + soft, y);
    let middle = max(1.0 - shadows - highlights, 0.0);
    let g = p.grades[0] * shadows + p.grades[1] * middle + p.grades[2] * highlights + p.grades[3];
    // Black and white stay clean.
    let room = smoothstep(0.0, 0.2, y) * (1.0 - 0.8 * smoothstep(0.8, 1.0, y));
    return rgb * (1.0 + g.w * (1.0 - y)) + g.rgb * room;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let px = id.xy + region.start;
    if any(px >= region.end) { return; }
    let texel = textureLoad(photo, px, 0);
    // Outside the photo its edge is repeated, for sharpening to work with.
    let inside = select(1.0, 0.0, texel.a < 0.0);
    let near = textureLoad(local, px, 0);
    let mask = local_at(px);
    let light = p.light + mask.light;
    let ends = p.ends + mask.ends;
    let haze = clamp(p.haze.w + mask.ends.w, -1.0, 1.0);
    var camera = texel.rgb;
    if n.width > 0u {
        camera = with_changes(camera, px, mask.colour.z);
    }
    let first = log2(max(dot(camera, p.luma_camera.xyz), 1.0 / 16384.0));
    var brightness = first;
    if haze != 0.0 {
        camera = dehaze(camera, near.z, haze);
        brightness = log2(max(dot(camera, p.luma_camera.xyz), 1.0 / 16384.0));
    }
    // Losing haze changes the surroundings by as much as the pixel itself.
    let wide = near.x + brightness - first;
    let narrow = near.y + brightness - first;

    // Tonal regions follow the smooth base, so local contrast survives.
    var base = BASE_EXPOSURE;
    if p.profile.w == 1.0 { base = 0.0; }
    let exposure = light.x + base;
    let stops = wide + light.x + BASE_EXPOSURE - log2(MIDDLE_GREY);
    var gain = exposure;
    // Any further, and the brightest parts would turn darker than the rest.
    gain += clamp(light.z, -1.3, 1.3) * 1.6 * smoothstep(-0.5, 3.0, stops);
    gain += clamp(light.w, -1.6, 1.6) * 2.0 * (1.0 - smoothstep(-5.0, 0.0, stops)) * smoothstep(-11.0, -6.0, stops);
    let midtones = exp2(-0.08 * stops * stops);
    gain += ends.z * 0.8 * (brightness - narrow) * midtones;

    var rgb = p.camera_to_work * neutralise(camera * p.balance.rgb * exp2(mask.balance.rgb), texel.a);
    if p.profile.x == 2.0 { rgb = apply_table(rgb, hue_map, p.hue_table); }
    rgb *= exp2(gain + mask.tint.rgb);
    if p.profile.x == 2.0 { rgb = apply_table(rgb, look_map, p.look_table); }

    // Saturation, with vibrance favouring muted colours.
    let y = dot(rgb, p.luma_work.xyz);
    let top = max(rgb.x, max(rgb.y, rgb.z));
    let bottom = min(rgb.x, min(rgb.y, rgb.z));
    let vividness = clamp((top - bottom) / max(top, 1e-4), 0.0, 1.0);
    let amount = 1.0 + p.colour.y + mask.colour.x + p.colour.x * (1.0 - vividness);
    rgb = mix(vec3f(y), rgb, max(amount, 0.0));

    if p.probe == 1u {
        let lab = to_lab(rgb);
        let hue = atan2(lab.z, lab.y);
        textureStore(output, px, vec4f(hue, length(lab.yz) / max(lab.x, 1e-3), lab.x, inside));
        return;
    }
    if p.colour.z != 0.0 || p.colour.w != 0.0 || mask.colour.y != 0.0 {
        rgb = mix_colours(rgb, mask.colour.y);
    }

    let contrast = exp2(light.y * 0.6);
    var glow = 0.0;
    if p.headroom > 0.0 {
        let bright = dot(rgb, p.luma_work.xyz) * exp2(ends.x + BASE_EXPOSURE - base);
        glow = shine(bright, BASE_CONTRAST * contrast);
    }
    if p.profile.w == 1.0 {
        rgb = p.work_to_look * camera_tone(rgb * exp2(ends.x), contrast);
        if p.ease > 0.0 { rgb = eased(rgb, p.ease); }
    } else {
        // A film-like shoulder.
        let power = BASE_CONTRAST * contrast;
        let white = shoulder(vec3f(exp2(BASE_EXPOSURE + HEADROOM - ends.x)), power).x;
        rgb = p.work_to_look * rgb;
        if p.ease > 0.0 { rgb = eased(rgb, p.ease); }
        rgb = shoulder(rgb, power) / white;
    }
    rgb = encode(clamp(rgb, vec3f(0.0), vec3f(1.0)));
    rgb += ends.y * 0.12 * (1.0 - rgb) * (1.0 - rgb) * (1.0 - rgb);
    if p.profile.x == 1.0 || p.profile.x == 3.0 { rgb = apply_lut(rgb); }

    rgb = vec3f(curve_at(rgb.x, 0u), curve_at(rgb.y, 1u), curve_at(rgb.z, 2u));
    if p.grading.w == 1.0 { rgb = grade(rgb); }
    if p.shadow_tint != 0.0 {
        let dark = 1.0 - clamp(dot(rgb, p.luma_look.xyz), 0.0, 1.0);
        let reach = dark * dark * dark * smoothstep(0.0, 0.1, 1.0 - dark);
        rgb += p.shadow_tint * 0.10 * reach * vec3f(0.5, -0.5, 0.5);
    }
    // Alpha is 0 outside the photo, and around 1 inside. How far it is from 1 tells
    // the next stage how much masks sharpen here.
    let sharper = 1.0 + 0.25 * clamp(mask.balance.w, -2.0, 2.0);
    rgb = clamp(rgb, vec3f(0.0), vec3f(1.0));
    if glow > 0.0 { rgb = encode(decode(rgb) * exp2(glow)); }
    textureStore(output, px, vec4f(rgb, inside * sharper));
}
