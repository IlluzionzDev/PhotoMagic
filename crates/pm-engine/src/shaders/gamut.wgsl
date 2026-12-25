// Brings colours inside the primaries that have to show them.
//
// A colour that a set of primaries cannot show has a channel below zero there.
// Cutting that channel off at zero shifts the hue, and makes one flat colour of
// everything beyond the edge. Here the colour moves towards grey instead, as
// bright as its brightest channel and all three channels alike, so the hue
// stays. Only colours close to the edge move, the closer the more, and none
// ends up outside.
//
// Measuring a colour by how far each channel is below the brightest is the way
// of the ACES reference gamut compression (Academy of Motion Picture Arts and
// Sciences, 2020). That bends each channel on its own, which keeps more colour
// and less of the hue.

// How far from grey a colour is before it moves at all: 1 is the edge.
const EASE_FROM = 0.9;

// `most` is how far the lowest channel is from the brightest, and more than
// EASE_FROM. `room` says how gently the curve bends: `color::ease_room` of how
// far beyond the edge colours are expected.
fn eased_by(rgb: vec3f, top: f32, most: f32, room: f32) -> vec3f {
    let over = most - EASE_FROM;
    let near = min(EASE_FROM + over / (1.0 + over / room), 1.0);
    return top - (top - rgb) * (near / most);
}

// `rgb` is linear light.
fn eased(rgb: vec3f, room: f32) -> vec3f {
    let top = max(rgb.r, max(rgb.g, rgb.b));
    let low = min(rgb.r, min(rgb.g, rgb.b));
    // Most colours are nowhere near the edge.
    if low >= (1.0 - EASE_FROM) * top { return rgb; }
    if top <= 0.0 { return vec3f(0.0); }
    return eased_by(rgb, top, (top - low) / top, room);
}

// The same where it depends on the lowest channel how far outside colours can
// be: `room` is for each of them.
fn eased_each(rgb: vec3f, room: vec3f) -> vec3f {
    let top = max(rgb.r, max(rgb.g, rgb.b));
    let low = min(rgb.r, min(rgb.g, rgb.b));
    if low >= (1.0 - EASE_FROM) * top { return rgb; }
    if top <= 0.0 { return vec3f(0.0); }
    let most = (top - low) / top;
    // Two channels that are about as low as each other decide together, or
    // colours would jump where they take turns.
    let share = smoothstep(vec3f(0.9), vec3f(1.0), (top - rgb) / (top * most));
    return eased_by(rgb, top, most, dot(share, room) / (share.r + share.g + share.b));
}
