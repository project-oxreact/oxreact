// SPDX-License-Identifier: MIT

// On Windows convert both DirectWrite masks and linear fallback masks
// through the sRGB transfer curve. Preblend once, using the paint color.
fn text_linear(channel: f32) -> f32 {
    if text_srgb {
        return select(pow((channel + 0.055) / 1.055, 2.4), channel / 12.92, channel <= 0.04045);
    }
    return pow(channel, text_gamma);
}

fn text_encoded(channel: f32) -> f32 {
    if text_srgb {
        return select(1.055 * pow(channel, 1.0 / 2.4) - 0.055, 12.92 * channel, channel <= 0.0031308);
    }
    return pow(channel, 1.0 / text_gamma);
}

fn text_coverage(coverage: f32, srgb: vec3f) -> f32 {
    if coverage <= 0.0 || coverage >= 1.0 {
        return coverage;
    }

    // Like Skia, bin each 8-bit channel and the luma into eight levels.
    // Core Graphics smooths the outline itself. Its preblend halves the
    // foreground channels before binning and adds no further contrast.
    let bins = vec3u(round(srgb * 255.0) * text_luma_scale) >> vec3u(5u);
    let channels = (bins << vec3u(5u)) | (bins << vec3u(2u)) | (bins >> vec3u(1u));
    let luma = (54u * channels.r + 183u * channels.g + 19u * channels.b) >> 13u;
    let foreground = f32((luma << 5u) | (luma << 2u) | (luma >> 1u)) / 255.0;
    let background = 1.0 - foreground;

    // Skia stores gamma as a truncated 2.6 fixed-point value. This gives
    // 140/64 for the Mac's 2.2 and 76/64 for the light-hinted path's 1.2.
    let background_light = text_linear(background);
    let foreground_light = text_linear(foreground);
    let contrasted = coverage + text_contrast * background_light * coverage * (1.0 - coverage);
    let blended = text_encoded(mix(background_light, foreground_light, contrasted));
    let corrected = clamp((blended - background) / (foreground - background), 0.0, 1.0);
    return round(corrected * 255.0) / 255.0;
}
