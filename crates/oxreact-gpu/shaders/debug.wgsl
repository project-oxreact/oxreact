// SPDX-License-Identifier: MIT
// Maps the overdraw counts to the heat map the overlay shows: one draw is
// ordinary and stays clear, then blue, green, yellow and red for five or more.

@group(0) @binding(0) var counts: texture_2d<f32>;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(corner * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn heat(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let count = u32(round(textureLoad(counts, vec2i(position.xy), 0).r * 255.0 / 8.0));
    var color = vec3f(1.0, 0.0, 0.0);
    switch count {
        case 0u, 1u: { return vec4f(0.0); }
        case 2u: { color = vec3f(0.0, 0.0, 1.0); }
        case 3u: { color = vec3f(0.0, 0.8, 0.0); }
        case 4u: { color = vec3f(1.0, 0.9, 0.0); }
        default: {}
    }
    // Premultiplied, at 55 percent.
    return vec4f(color * 0.55, 0.55);
}
