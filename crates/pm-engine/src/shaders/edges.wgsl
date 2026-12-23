// Compares the surroundings of each healed spot with those of its source, so the
// source can be given the light and colour of the place it goes to.

struct Wave { first: u32, count: u32 }

@group(0) @binding(11) var<storage, read_write> edges: array<vec4f>;
@group(0) @binding(12) var<uniform> wave: Wave;

@compute @workgroup_size(8, 1)
fn main(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= wave.count { return; }
    let edge = spots[u32(spots[0].w) + wave.first + id.x];
    let spot = u32(edge.z);
    let here = repaired(edge.xy, edge.w, spot).texel.rgb;
    let there = repaired(edge.xy + spots[spot * 3u + 2u].xy, edge.w, spot).texel.rgb;
    let least = vec3f(1e-5);
    edges[wave.first + id.x] = vec4f(
        log2(max(here + FLOOR, least)) - log2(max(there + FLOOR, least)), 0.0);
}
