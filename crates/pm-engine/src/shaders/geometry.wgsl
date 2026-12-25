// Finds which part of the sensor each output pixel shows, and samples it. Crop,
// straightening, perspective and the lens are all handled in this one step, so
// the photo is only ever resampled once.
//
// This is built twice. With REPAIRS it only draws what is close to a spot, on
// top of what the other has drawn. In one, repairs would slow down every pixel.

@group(0) @binding(3) var analysis: texture_2d<f32>;
@group(0) @binding(4) var haze: texture_2d<f32>;
// Colour, and how clipped it is. Alpha is -1 outside the photo.
@group(0) @binding(6) var output: texture_storage_2d<rgba16float, write>;
// Wide base, narrow base (both log brightness) and haze.
@group(0) @binding(7) var local: texture_storage_2d<rgba16float, write>;
// Colours to borrow where the sensor was full, and how far to trust them.
@group(0) @binding(8) var spill: texture_2d<f32>;

// How healed spots differ from their sources, measured in `edges.wgsl`.
@group(0) @binding(11) var<storage, read> edges: array<vec4f>;

// The whole photo out of focus, with how much of that to show, and the wide base,
// the narrow base and the haze that go with it. See `blur.wgsl`.
@group(0) @binding(15) var soft: texture_2d<f32>;
@group(0) @binding(16) var soft_local: texture_2d<f32>;

// The pixels to work out. The others already hold what they should.
struct Region {
    start: vec2u,
    end: vec2u,
    keep: vec4u,        // only noise reduction has a use for this
}
@group(0) @binding(30) var<uniform> region: Region;

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let px = id.xy + region.start;
    if any(px >= region.end) { return; }
    let h = p.matrix * vec3f(vec2f(vec2i(px) + p.offset) + 0.5, 1.0);
    let place = h.xy / max(h.z, 1e-3);

    var bend = vec4f(1.0);
    if p.lens == 1u { bend = lens_at(length(place)); }
    let level = select(p.level, SHARP, p.sharp == 1u);
    let at = place * bend.y;
    let uv = to_uv(at);
    let fringed = p.lens == 1u && (bend.x != bend.y || bend.z != bend.y);
    var all = Repaired();
    if REPAIRS {
        // Red and blue come from slightly different places.
        let apart = max(abs(bend.x - bend.y), abs(bend.z - bend.y)) * length(place);
        if !has_spots(at, apart) { return; }
        all = repaired(at, level, 0xffffffffu);
        if fringed {
            all.texel.r = repaired(place * bend.x, level, 0xffffffffu).texel.r;
            all.texel.b = repaired(place * bend.z, level, 0xffffffffu).texel.b;
        }
    } else {
        all.texel = sample(uv, level);
        if fringed {
            all.texel.r = sample(to_uv(place * bend.x), level).r;
            all.texel.b = sample(to_uv(place * bend.z), level).b;
        }
    }
    let texel = all.texel;
    let source = to_uv(at + all.shift);
    // A blown-out spot takes its colour from what is around it. Whatever cannot
    // be trusted stays marked as clipped, and becomes white later on.
    let clipped = clamp(texel.a, 0.0, 1.0);
    var near = textureSampleLevel(spill, smooth_sampler, uv, 0.0);
    if all.share > 0.0 {
        near = mix(near, textureSampleLevel(spill, smooth_sampler, source, 0.0), all.share);
    }
    let peak = max(texel.r, max(texel.g, texel.b));
    let known = mix(texel.rgb, peak * near.rgb, clipped * near.a);
    // Sharp resampling can dip slightly below zero next to bright edges.
    var camera = max(known, vec3f(-0.002)) * bend.w;

    let brightness = log2(max(dot(camera, p.luma.xyz), 1.0 / 16384.0));
    let lift = log2(bend.w);
    let fit = textureSampleLevel(analysis, smooth_sampler, uv, 0.0);
    let hazy = textureSampleLevel(haze, smooth_sampler, uv, 0.0);
    let before = brightness - lift;
    var bases = vec3f(fit.x * before + fit.y, fit.z * before + fit.w, hazy.x * before + hazy.y);
    if all.share > 0.0 {
        // Around a repaired place these still know what used to be there.
        let fit = textureSampleLevel(analysis, smooth_sampler, source, 0.0);
        let hazy = textureSampleLevel(haze, smooth_sampler, source, 0.0);
        let then = before - all.stops;
        bases = mix(bases, vec3f(
            fit.x * then + fit.y + all.stops,
            fit.z * then + fit.w + all.stops,
            hazy.x * then + hazy.y), all.share);
    }
    var burnt = clipped * (1.0 - near.a);
    if p.blurred == 1u {
        let blur = textureSampleLevel(soft, smooth_sampler, uv, 0.0);
        camera = mix(camera, blur.rgb * bend.w, blur.a);
        bases = mix(bases, textureSampleLevel(soft_local, smooth_sampler, uv, 0.0).xyz, blur.a);
        burnt *= 1.0 - blur.a;
    }
    textureStore(local, px, vec4f(bases.xy + lift, clamp(bases.z, 0.0, 1.0), 0.0));

    // A little slack keeps rounding from leaving holes along the edges.
    let slack = 1e-4;
    let outside = h.z <= 0.0 || any(uv < vec2f(-slack)) || any(uv > vec2f(1.0 + slack));
    textureStore(output, px, vec4f(camera, select(burnt, -1.0, outside)));
}
