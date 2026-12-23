// The whole thumbnail grid is one instanced draw.

struct Params { srgb_to_display: mat3x3f, size: vec2f, scroll: f32, corner: f32 }
struct Cell {
    @location(0) rect: vec4f,    // x, y, width, height in pixels, before scrolling
    @location(1) layer: u32,     // atlas layer, or NONE while loading
    @location(2) state: u32,     // bit 0: current, bit 1: edited, bit 2: selected
}
struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) local: vec2f,
    @location(1) @interpolate(flat) size: vec2f,
    @location(2) @interpolate(flat) layer: u32,
    @location(3) @interpolate(flat) state: u32,
}

const NONE = 0xffffffffu;

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var atlas: texture_2d_array<f32>;
@group(0) @binding(2) var smooth_sampler: sampler;

fn decode(x: vec3f) -> vec3f {
    return select(pow((x + 0.055) / 1.055, vec3f(2.4)), x / 12.92, x <= vec3f(0.04045));
}
fn encode(x: vec3f) -> vec3f {
    let high = 1.055 * pow(max(x, vec3f(0.0)), vec3f(1.0 / 2.4)) - 0.055;
    return select(high, x * 12.92, x <= vec3f(0.0031308));
}

@vertex
fn vertex(@builtin(vertex_index) index: u32, cell: Cell) -> Vertex {
    let corner = vec2f(f32(index & 1u), f32(index >> 1u));
    let at = cell.rect.xy + corner * cell.rect.zw - vec2f(0.0, p.scroll);
    var out: Vertex;
    out.position = vec4f(at / p.size * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0);
    out.local = corner * cell.rect.zw;
    out.size = cell.rect.zw;
    out.layer = cell.layer;
    out.state = cell.state;
    return out;
}

@fragment
fn fragment(in: Vertex) -> @location(0) vec4f {
    let uv = in.local / in.size;
    let image = textureSampleLevel(atlas, smooth_sampler, uv, min(in.layer, 1023u), 0.0).rgb;
    let converted = encode(p.srgb_to_display * decode(image));
    var colour = select(converted, vec3f(0.16), in.layer == NONE);
    let half_size = in.size * 0.5;
    let q = abs(in.local - half_size) - half_size + p.corner;
    let edge = length(max(q, vec2f(0.0))) - p.corner;
    if (in.state & 2u) == 2u {
        // A small light dot with a dark rim marks an edited photo.
        let distance_in = length(in.local - (in.size - vec2f(20.0)));
        colour = mix(colour, vec3f(0.08), clamp(9.5 - distance_in, 0.0, 1.0));
        colour = mix(colour, vec3f(0.95), clamp(6.5 - distance_in, 0.0, 1.0));
    }
    if (in.state & 5u) != 0u && edge > -3.0 {
        colour = select(vec3f(0.6), vec3f(0.95), (in.state & 1u) == 1u);
    }
    let alpha = clamp(0.5 - edge, 0.0, 1.0);
    return vec4f(colour, alpha);
}
