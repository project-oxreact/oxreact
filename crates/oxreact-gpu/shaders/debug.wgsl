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

// The atlas viewer: one page scaled into a rectangle of the target.
struct Blit {
    // The destination in clip space: left, top, right, bottom.
    rect: vec4f,
    // x is 1 for an R8 coverage page, 0 for a premultiplied colour page.
    mode: vec4f,
}

@group(0) @binding(0) var<uniform> blit: Blit;
@group(0) @binding(1) var page: texture_2d<f32>;
@group(0) @binding(2) var page_sampler: sampler;

struct BlitVertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn blit_vertex(@builtin(vertex_index) index: u32) -> BlitVertex {
    let corner = vec2f(f32(index & 1u), f32(index >> 1u));
    let position = mix(blit.rect.xy, blit.rect.zw, corner);
    return BlitVertex(vec4f(position, 0.0, 1.0), corner);
}

@fragment
fn blit_page(in: BlitVertex) -> @location(0) vec4f {
    let texel = textureSample(page, page_sampler, in.uv);
    // Opaque: coverage shows as grey, colour over a mid-grey ground so
    // transparent texels are visible as such.
    let ground = vec3f(0.18);
    if blit.mode.x > 0.5 {
        return vec4f(mix(ground, vec3f(1.0), texel.r), 1.0);
    }
    return vec4f(texel.rgb + ground * (1.0 - texel.a), 1.0);
}
