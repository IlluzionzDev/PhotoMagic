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

// The colour of a pixel in which the sensor was full, and how much of it was
// still measured.
//
// A channel that was not full says what it measured, and stays. A full one only
// says that there was at least that much. What is around says which colour it
// probably was: the guess is that colour with some white, since colours grow
// paler towards a light. How much of each is settled by what was measured: by
// two channels outright, by one together with the least that a full one must
// have been. Whatever that leaves open is taken to be white, and so is a pixel
// of which nothing was measured: a wrong white is far less wrong than a wrong
// colour.
fn rebuild(colour: vec3f, near: vec4f) -> vec4f {
    let full = smoothstep(vec3f(0.85), vec3f(0.97), colour / p.full.rgb);
    let measured = 1.0 - full;
    let peak = max(colour.r, max(colour.g, colour.b));
    // Towards a place where nothing was measured the colour pales by and by,
    // or the white there would have an edge.
    let filled = colour / p.full.rgb;
    let some = 1.0 - smoothstep(0.7, 0.97, min(filled.r, min(filled.g, filled.b)));
    if some <= 0.0 { return vec4f(vec3f(peak), 0.0); }

    let ones = measured.r + measured.g + measured.b;
    let seen = max(colour, vec3f(0.0));
    // What is around, paler the less it can be trusted. Only how its channels
    // lie between one another counts from here on.
    let around = mix(vec3f(1.0), near.rgb, near.a);
    let apart = around - dot(measured, around) / ones;
    let level = dot(measured, seen) / ones;
    // How much of the colour around goes with what the measured channels show.
    // Channels that the colour has as much of say nothing, and little counts
    // for little, or noise would decide.
    let spread = dot(measured, apart * apart) / ones;
    let sure = spread / (spread + 0.003);
    let shown = dot(measured, apart * (seen - level)) / ones / (spread + 0.003);
    // The least there has to be of it for a full channel to reach what it
    // recorded.
    let needs = full * clamp(apart / 0.05, vec3f(0.0), vec3f(1.0))
        * max(seen - level, vec3f(0.0)) / max(apart, vec3f(0.02));
    let needed = max(needs.r, max(needs.g, needs.b));
    let times = max(shown + (1.0 - sure) * needed, 0.0);
    let like = clamp(level + times * apart, vec3f(0.0), vec3f(4.0 * peak));
    let partly = mix(colour, max(colour, like), full);
    return vec4f(mix(vec3f(peak), partly, some), some);
}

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
    // A blown-out spot takes its colour from what is around it. Where nothing
    // was measured it stays marked as clipped, and is white whatever the white
    // balance is set to later on.
    let clipped = clamp(texel.a, 0.0, 1.0);
    var near = textureSampleLevel(spill, smooth_sampler, uv, 0.0);
    if all.share > 0.0 {
        near = mix(near, textureSampleLevel(spill, smooth_sampler, source, 0.0), all.share);
    }
    var known = texel.rgb;
    var burnt = clipped;
    if p.full.w > 0.0 {
        if clipped > 0.0 {
            let rebuilt = rebuild(texel.rgb, near);
            known = mix(texel.rgb, rebuilt.rgb, clipped);
            burnt = clipped * (1.0 - rebuilt.a);
        }
    } else {
        // Not from a sensor: nothing says where each channel was full.
        let peak = max(texel.r, max(texel.g, texel.b));
        known = mix(texel.rgb, peak * near.rgb, clipped * near.a);
        burnt = clipped * (1.0 - near.a);
    }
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
