// The source of a spot can lie in an earlier spot, and that one's source in one
// still earlier. Shaders cannot call themselves, so this is repeated once for
// each step, with LEVEL and DEEPER replaced by numbers.
fn repaired_LEVEL(place: vec2f, level: f32, before: u32) -> vec4f {
    var texel = sample(to_uv(place), level);
    let cell = cell_of(place);
    for (var i = lists[cell]; i < lists[cell + 1u]; i++) {
        let spot = lists[i];
        if spot >= before { break; }
        let cover = coverage(spot, place);
        if cover.amount <= 0.0 { continue; }
        if is_removed(spot) {
            texel = mix(texel, filled(spot, place, level).texel, cover.amount);
            continue;
        }
        var source = texel;
        if !is_red_eye(spot) {
            source = repaired_DEEPER(place + spots[spot * 3u + 2u].xy, level, spot);
        }
        texel = mix(texel, replaced(spot, place, cover.piece, texel, source), cover.amount);
    }
    return texel;
}

