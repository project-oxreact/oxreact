// SPDX-License-Identifier: MIT

fn text_coverage(coverage: f32, srgb: vec3f) -> f32 {
    if coverage <= 0.0 || coverage >= 1.0 {
        return coverage;
    }

    // Match Skia's grayscale preblend using the text color alone, so
    // the same unmodified glyph atlas can serve different colors and layers.
    // Skia bins each 8-bit channel and the resulting luma into eight levels.
    let bins = vec3u(round(srgb * 255.0)) >> vec3u(5u);
    let channels = (bins << vec3u(5u)) | (bins << vec3u(2u)) | (bins >> vec3u(1u));
    let luma = (54u * channels.r + 183u * channels.g + 19u * channels.b) >> 13u;
    let foreground = f32((luma << 5u) | (luma << 2u) | (luma >> 1u)) / 255.0;
    let background = 1.0 - foreground;

    let background_light = probe_linear(background);
    let foreground_light = probe_linear(foreground);
    let contrasted = coverage + 0.5 * background_light * coverage * (1.0 - coverage);
    let blended = probe_srgb(mix(background_light, foreground_light, contrasted));
    let corrected = clamp((blended - background) / (foreground - background), 0.0, 1.0);
    return round(corrected * 255.0) / 255.0;
}

fn probe_linear(channel: f32) -> f32 {
    return select(pow((channel + 0.055) / 1.055, 2.4), channel / 12.92, channel <= 0.04045);
}

fn probe_srgb(channel: f32) -> f32 {
    return select(1.055 * pow(channel, 1.0 / 2.4) - 0.055, 12.92 * channel, channel <= 0.0031308);
}
