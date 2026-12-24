// Blurs the photo the way a fast lens would, by how far away things are. This
// works on a small version of the whole photo. What is in focus is not taken from
// here, so nobody sees how small it is.
//
// Every pixel gathers the light of all that are blurred far enough to reach it.
// Something in front may cover what is behind it, but not the other way round.

struct Params {
    half: vec2f,        // half the photo's size, in half diagonals
    layer: u32,         // which map holds the distances
    focus: f32,         // from 0 for the nearest thing to 1 for the farthest
    range: f32,         // how far in front and behind it is still sharp
    most: f32,          // the largest radius there can be, in pixels
    glow: f32,          // how much brighter the brightest places become
    pad: f32,
    to_place_x: vec4f,  // texture coordinates to a place on the sensor
    to_place_y: vec4f,
}

@group(0) @binding(0) var<uniform> p: Params;
// Colours, then log brightness of the surroundings and haze.
@group(0) @binding(1) var colours: texture_2d<f32>;
@group(0) @binding(2) var around: texture_2d<f32>;
@group(0) @binding(3) var found: texture_2d_array<f32>;
@group(0) @binding(4) var smoothly: sampler;
@group(0) @binding(5) var first_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var second_out: texture_storage_2d<rgba16float, write>;
// The largest radius near each tile.
@group(0) @binding(7) var reaches: texture_2d<f32>;

const TILE = 16;
const TURN = 2.399963;      // the golden angle spreads points evenly over a disc
const PI = 3.14159265;

// How far away a pixel is, from 0 to 1. The map holds how that follows from the
// colour.
fn distance_of(id: vec2i) -> f32 {
    let size = vec2i(textureDimensions(first_out));
    let at = clamp(id, vec2i(0), size - 1);
    let uv = vec3f((vec2f(at) + 0.5) / vec2f(size), 1.0);
    let place = vec2f(dot(p.to_place_x.xyz, uv), dot(p.to_place_y.xyz, uv));
    let spot = clamp(place / p.half * 0.5 + 0.5, vec2f(0.0), vec2f(1.0));
    let map = textureSampleLevel(found, smoothly, spot, p.layer, 0.0);
    let light = max(textureLoad(colours, at, 0).rgb, vec3f(0.0));
    return clamp(dot(map.rgb, pow(light, vec3f(1.0 / 3.0))) + map.a, 0.0, 1.0);
}

// Colours, and a radius that is negative for things in front.
@compute @workgroup_size(8, 8)
fn measure(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(first_out);
    if any(id.xy >= size) { return; }
    let texel = textureLoad(colours, id.xy, 0);
    // Single hairs that shine would otherwise be taken for something far away.
    var depth = 0.0;
    for (var i = 0; i < 9; i++) {
        let step = vec2i(i % 3, i / 3) - 1;
        let weight = f32((2 - abs(step.x)) * (2 - abs(step.y))) / 16.0;
        depth += weight * distance_of(vec2i(id.xy) + step);
    }
    let light = max(texel.rgb, vec3f(0.0));
    let off = depth - p.focus;
    let radius = sign(off) * max(abs(off) - p.range, 0.0) * p.most;

    // Where the sensor was full, there is no colour left but white.
    let peak = max(light.r, max(light.g, light.b));
    let colour = mix(light, vec3f(peak), clamp(texel.a, 0.0, 1.0));
    // Lamps are far brighter than any sensor can tell.
    let glow = 1.0 + p.glow * smoothstep(0.5, 1.0, peak);
    textureStore(first_out, id.xy, vec4f(colour * glow, radius));
}

// The largest radius in each tile, of anything and of things in front.
@compute @workgroup_size(8, 8)
fn tiles(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(first_out)) { return; }
    let last = vec2i(textureDimensions(colours)) - 1;
    var most = vec2f(0.0);
    for (var y = 0; y < TILE; y++) {
        for (var x = 0; x < TILE; x++) {
            let radius = textureLoad(colours, min(vec2i(id.xy) * TILE + vec2i(x, y), last), 0).a;
            most = max(most, vec2f(abs(radius), -radius));
        }
    }
    textureStore(first_out, id.xy, vec4f(most, 0.0, 0.0));
}

// The same including all tiles that things could reach over from.
@compute @workgroup_size(8, 8)
fn spread(@builtin(global_invocation_id) id: vec3u) {
    let size = vec2i(textureDimensions(first_out));
    if any(vec2i(id.xy) >= size) { return; }
    let reach = i32(ceil(p.most / f32(TILE))) + 1;
    var most = textureLoad(reaches, id.xy, 0).x;
    for (var y = -reach; y <= reach; y++) {
        for (var x = -reach; x <= reach; x++) {
            let at = vec2i(id.xy) + vec2i(x, y);
            if any(at < vec2i(0)) || any(at >= size) { continue; }
            let gap = f32(max(max(abs(x), abs(y)) - 1, 0) * TILE);
            let front = textureLoad(reaches, at, 0).y;
            if front > gap { most = max(most, front); }
        }
    }
    textureStore(first_out, id.xy, vec4f(most, 0.0, 0.0, 0.0));
}

// How much of what is gathered shows, by how blurred a pixel itself is.
fn own_share(radius: f32) -> f32 {
    return smoothstep(0.4, 1.4, abs(radius));
}

const POINTS = 96;

@compute @workgroup_size(8, 8)
fn gather(@builtin(global_invocation_id) id: vec3u) {
    let size = vec2f(textureDimensions(first_out));
    if any(vec2f(id.xy) >= size) { return; }
    let here = textureLoad(colours, id.xy, 0);
    let near_here = textureLoad(around, id.xy, 0);
    let reach = textureLoad(reaches, vec2i(id.xy) / TILE, 0).x;
    if reach < 0.5 {
        textureStore(first_out, id.xy, vec4f(here.rgb, 0.0));
        textureStore(second_out, id.xy, vec4f(near_here.xyz, 0.0));
        return;
    }
    let own = abs(here.a);
    let is_front = here.a < 0.0;
    // Everything behind, or as far away as this, and everything in front.
    var back = vec4f(0.0);
    var back_around = vec3f(0.0);
    var front = vec4f(0.0);
    var front_around = vec3f(0.0);
    var front_radius = 0.0;
    let area = reach * reach / f32(POINTS);
    for (var i = 0; i < POINTS; i++) {
        let r = sqrt((f32(i) + 0.5) / f32(POINTS)) * reach;
        let turn = f32(i) * TURN;
        let at = (vec2f(id.xy) + 0.5 + r * vec2f(cos(turn), sin(turn))) / size;
        if any(at < vec2f(0.0)) || any(at > vec2f(1.0)) { continue; }
        let there = textureSampleLevel(colours, smoothly, at, 0.0);
        let radius = abs(there.a);
        let surroundings = textureSampleLevel(around, smoothly, at, 0.0).xyz;
        if there.a < 0.0 {
            // Its light is spread over the whole disc.
            let weight = smoothstep(r - 1.0, r + 1.0, radius) * area / max(radius * radius, 1.0);
            front += vec4f(there.rgb, 1.0) * weight;
            front_around += surroundings * weight;
            front_radius += radius * weight;
        } else {
            // What is sharp here hides the blur of what is behind it.
            let seen = select(min(radius, own), max(radius, own), is_front);
            let weight = smoothstep(r - 1.0, r + 1.0, seen) / max(seen * seen, 1.0);
            back += vec4f(there.rgb, 1.0) * weight;
            back_around += surroundings * weight;
        }
    }
    // Nothing may be close enough to count, but the pixel itself always is.
    if back.a < 1e-6 {
        back = vec4f(here.rgb, 1.0);
        back_around = near_here.xyz;
    }
    let covered = min(front.a, 1.0);
    let front_part = 1.0 / max(front.a, 1e-6);
    let behind = (1.0 - covered) * own_share(here.a);
    let share = covered + behind;
    let part = 1.0 / max(share, 1e-6);
    let colour = (front.rgb * front_part * covered + back.rgb / back.a * behind) * part;
    let other = (front_around * front_part * covered + back_around / back.a * behind) * part;
    // How far the light of single points has to be spread to close the gaps.
    let gap = mix(own, front_radius * front_part, covered);
    let use_here = share < 1e-4;
    textureStore(first_out, id.xy, vec4f(select(colour, here.rgb, use_here), share));
    textureStore(second_out, id.xy, vec4f(select(other, near_here.xyz, use_here), gap));
}

const FILLING = 16;

// Closes the gaps between the points that were looked at.
@compute @workgroup_size(8, 8)
fn smooth_out(@builtin(global_invocation_id) id: vec3u) {
    let size = vec2f(textureDimensions(first_out));
    if any(vec2f(id.xy) >= size) { return; }
    let here = textureLoad(colours, id.xy, 0);
    let near_here = textureLoad(around, id.xy, 0);
    let reach = near_here.w * 1.3 / sqrt(f32(POINTS)) + 0.5;
    var sum = vec4f(here.rgb, 1.0) * here.a;
    var other = near_here.xyz * here.a;
    var shares = here.a;
    if here.a > 0.0 {
        for (var i = 0; i < FILLING; i++) {
            let r = sqrt((f32(i) + 0.5) / f32(FILLING)) * reach;
            let turn = f32(i) * TURN;
            let at = (vec2f(id.xy) + 0.5 + r * vec2f(cos(turn), sin(turn))) / size;
            let there = textureSampleLevel(colours, smoothly, at, 0.0);
            let surroundings = textureSampleLevel(around, smoothly, at, 0.0);
            sum += vec4f(there.rgb, 1.0) * there.a;
            other += surroundings.xyz * there.a;
            shares += there.a;
        }
    }
    let share = max(here.a, shares / f32(FILLING + 1));
    let part = 1.0 / max(sum.a, 1e-6);
    let nothing = sum.a < 1e-4;
    textureStore(first_out, id.xy, vec4f(select(sum.rgb * part, here.rgb, nothing), share));
    textureStore(second_out, id.xy, vec4f(select(other * part, near_here.xyz, nothing), 0.0));
}
