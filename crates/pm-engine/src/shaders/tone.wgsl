// The merged adjustment pass. It samples the photo for the visible area and
// applies every slider in one go, writing display-encoded colour.

struct Params {
    camera_to_work: mat3x3f,
    work_to_display: mat3x3f,
    to_photo_x: vec4f,      // output pixel to photo coordinates (affine rows)
    to_photo_y: vec4f,
    luma_camera: vec4f,
    luma_work: vec4f,
    area: vec4f,            // the picture in output pixels: left, top, right, bottom
    balance: vec4f,         // relative white balance gains, w = level of detail
    light: vec4f,           // exposure (stops), contrast, highlights, shadows
    ends: vec4f,            // whites, blacks, clarity, 1 = sharp resampling
    colour: vec4f,          // vibrance, saturation, 0, 0
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> curve: array<f32, 256>;
@group(0) @binding(2) var photo: texture_2d<f32>;
@group(0) @binding(3) var analysis: texture_2d<f32>;
@group(0) @binding(4) var smooth_sampler: sampler;
@group(0) @binding(5) var output: texture_storage_2d<rgba16float, write>;

const MIDDLE_GREY = 0.18;
const BASE_EXPOSURE = 0.85;  // stops; with the contrast, fitted to the camera's own JPEGs
const BASE_CONTRAST = 1.6;
const HEADROOM = 1.0;        // stops above sensor saturation that reach white

fn shoulder(x: vec3f, contrast: f32) -> vec3f {
    let k = pow(MIDDLE_GREY, contrast) * (1.0 / MIDDLE_GREY - 1.0);
    let y = pow(max(x, vec3f(0.0)), vec3f(contrast));
    return y / (y + k);
}

fn encode(x: vec3f) -> vec3f {
    let low = x * 12.92;
    let high = 1.055 * pow(max(x, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055;
    return select(high, low, x <= vec3f(0.0031308));
}

fn apply_curve(x: f32) -> f32 {
    let at = clamp(x, 0.0, 1.0) * 255.0;
    let i = u32(at);
    return mix(curve[i], curve[min(i + 1u, 255u)], fract(at));
}

// Catmull-Rom interpolation (as nine bilinear reads). Straightening at full
// size needs it: bilinear alone would soften the picture.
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
    let x = array(middle.x - 1.0, middle.x + w2.x / w12.x, middle.x + 2.0);
    let y = array(middle.y - 1.0, middle.y + w2.y / w12.y, middle.y + 2.0);
    let wx = array(w0.x, w12.x, w3.x);
    let wy = array(w0.y, w12.y, w3.y);
    var sum = vec4f(0.0);
    for (var j = 0; j < 3; j++) {
        for (var i = 0; i < 3; i++) {
            let point = vec2f(x[i], y[j]) / size;
            sum += textureSampleLevel(photo, smooth_sampler, point, 0.0) * wx[i] * wy[j];
        }
    }
    return sum;
}

// Channels clip at different levels once balanced, which would tint blown
// highlights. Fade them to white instead.
fn neutralise(rgb: vec3f, clipped: f32) -> vec3f {
    let peak = max(rgb.x, max(rgb.y, rgb.z));
    return mix(rgb, vec3f(peak), clamp(clipped, 0.0, 1.0));
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(output)) { return; }
    let pixel = vec3f(vec2f(id.xy) + 0.5, 1.0);
    let uv = vec2f(dot(p.to_photo_x.xyz, pixel), dot(p.to_photo_y.xyz, pixel));
    // A little slack keeps rounding from leaving holes along the edges.
    let outside = any(pixel.xy < p.area.xy) || any(pixel.xy > p.area.zw);
    if outside || any(uv < vec2f(-1e-4)) || any(uv > vec2f(1.0001)) {
        textureStore(output, id.xy, vec4f(0.0));
        return;
    }

    var texel: vec4f;
    if p.ends.w == 1.0 {
        texel = sample_sharp(uv);
    } else {
        texel = textureSampleLevel(photo, smooth_sampler, uv, p.balance.w);
    }
    let camera = texel.rgb;
    let brightness = log2(max(dot(camera, p.luma_camera.xyz), 1.0 / 16384.0));
    let fit = textureSampleLevel(analysis, smooth_sampler, uv, 0.0);
    let wide = fit.x * brightness + fit.y;
    let narrow = fit.z * brightness + fit.w;

    // Tonal regions follow the smooth base, so local contrast survives.
    let exposure = p.light.x + BASE_EXPOSURE;
    let stops = wide + exposure - log2(MIDDLE_GREY);
    var gain = exposure;
    gain += p.light.z * 1.6 * smoothstep(-0.5, 3.0, stops);
    gain += p.light.w * 2.0 * (1.0 - smoothstep(-5.0, 0.0, stops)) * smoothstep(-11.0, -6.0, stops);
    let midtones = exp2(-0.08 * stops * stops);
    gain += p.ends.z * 0.8 * (brightness - narrow) * midtones;

    var rgb = p.camera_to_work * neutralise(camera * p.balance.rgb, texel.a) * exp2(gain);

    // Saturation, with vibrance favouring muted colours.
    let y = dot(rgb, p.luma_work.xyz);
    let top = max(rgb.x, max(rgb.y, rgb.z));
    let bottom = min(rgb.x, min(rgb.y, rgb.z));
    let vividness = clamp((top - bottom) / max(top, 1e-4), 0.0, 1.0);
    let amount = 1.0 + p.colour.y + p.colour.x * (1.0 - vividness);
    rgb = mix(vec3f(y), rgb, max(amount, 0.0));

    // Film-like shoulder in display primaries.
    rgb = p.work_to_display * rgb;
    let contrast = BASE_CONTRAST * exp2(p.light.y * 0.6);
    let white = shoulder(vec3f(exp2(BASE_EXPOSURE + HEADROOM - p.ends.x)), contrast).x;
    rgb = shoulder(rgb, contrast) / white;
    rgb = encode(clamp(rgb, vec3f(0.0), vec3f(1.0)));
    rgb += p.ends.y * 0.12 * (1.0 - rgb) * (1.0 - rgb) * (1.0 - rgb);

    textureStore(output, id.xy, vec4f(
        apply_curve(rgb.x), apply_curve(rgb.y), apply_curve(rgb.z), 1.0));
}
