// SPDX-License-Identifier: MIT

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
    let background_light = pow(background, text_gamma);
    let foreground_light = pow(foreground, text_gamma);
    let contrasted = coverage + text_contrast * background_light * coverage * (1.0 - coverage);
    let blended = pow(mix(background_light, foreground_light, contrasted), 1.0 / text_gamma);
    let corrected = clamp((blended - background) / (foreground - background), 0.0, 1.0);
    return round(corrected * 255.0) / 255.0;
}
