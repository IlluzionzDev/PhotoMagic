// Paints brush strokes into a map that is fixed to the photo. The map is cut
// into cells, and each cell has a list of the pieces of line that can reach it,
// in the order they were painted. Only cells where something changed are done.

struct Params {
    origin: vec2u,      // the first cell, in texels
    across: u32,        // cells from side to side
    width: u32,         // of the whole map, in texels; always even
    start: u32,         // where this map begins, in words
    height: u32,        // of the whole map, in texels
}

// A straight piece of a stroke.
struct Piece {
    a: vec4f,           // x, y, pressure, radius
    b: vec4f,           // x, y, pressure, radius up to which it is full
    c: vec4f,           // flow, density, 1 = erase, the number of the stroke
}

const CELL = 32u;

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> pieces: array<Piece>;
@group(0) @binding(2) var<storage, read> cells: array<vec2u>;   // first item, how many
@group(0) @binding(3) var<storage, read> items: array<u32>;
// Two texels to a word.
@group(0) @binding(4) var<storage, read_write> map: array<u32>;

fn painted(at: vec2f, cell: vec2u) -> f32 {
    var total = 0.0;
    var best = 0.0;
    var last = Piece();
    last.c.w = -1.0;
    for (var i = cell.x; i < cell.x + cell.y; i++) {
        let piece = pieces[items[i]];
        if piece.c.w != last.c.w {
            total = laid_over(total, best, last.c);
            best = 0.0;
            last = piece;
        }
        let along = piece.b.xy - piece.a.xy;
        let away = at - piece.a.xy;
        let t = clamp(dot(away, along) / max(dot(along, along), 1e-9), 0.0, 1.0);
        let far = length(away - along * t);
        // Within one stroke nothing builds up, however slowly it was drawn.
        let here = 1.0 - smoothstep(piece.b.w, piece.a.w, far);
        best = max(best, here * mix(piece.a.z, piece.b.z, t));
    }
    return laid_over(total, best, last.c);
}

fn laid_over(total: f32, stroke: f32, how: vec4f) -> f32 {
    let strength = stroke * how.x;
    if how.z == 1.0 { return total * (1.0 - strength); }
    return max(total, mix(total, how.y, strength));
}

@compute @workgroup_size(4, 8)
fn main(@builtin(global_invocation_id) id: vec3u) {
    let within = id.xy * vec2u(2u, 1u);
    let place = within / CELL;
    let cell = cells[place.y * p.across + place.x];
    let texel = p.origin + within;
    // The last groups reach past the map, into the next row or the next map.
    if texel.x >= p.width || texel.y >= p.height { return; }
    let at = vec2f(texel) + 0.5;
    let pair = vec2f(painted(at, cell), painted(at + vec2f(1.0, 0.0), cell));
    map[p.start + (texel.y * p.width + texel.x) / 2u] = pack2x16unorm(pair);
}
