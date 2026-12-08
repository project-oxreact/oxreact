// SPDX-License-Identifier: MIT

use color::{ColorSpaceTag as Tag, DynamicColor, HueDirection};
use oxreact_paint::{ColorSpace, Gradient, HueInterpolation, PaintColor};

pub(super) fn srgb(color: PaintColor) -> [f32; 4] {
    dynamic(color)
        .convert(Tag::Srgb)
        .components
        .map(|x| x.clamp(0.0, 1.0))
}

/// Chromium's `currentcolor` bevel pair, dark then light.
const CURRENT_COLOR_BEVEL: [[f32; 4]; 2] = [
    [154.0 / 255.0, 154.0 / 255.0, 154.0 / 255.0, 1.0],
    [238.0 / 255.0, 238.0 / 255.0, 238.0 / 255.0, 1.0],
];

/// The dark and light sRGB colours of an inset, outset, groove or ridge
/// side, as Chromium derives them. The `currentcolor` keyword on a border
/// gives a fixed grey pair, whatever the text colour.
pub(super) fn bevel(color: [f32; 4], current_color: bool) -> [[f32; 4]; 2] {
    if current_color {
        return CURRENT_COLOR_BEVEL;
    }
    // Colours no brighter than rgb(32, 32, 32) have no room to darken, so
    // both shades are lighter than the colour.
    if luminance(color) <= luminance([32.0 / 255.0, 32.0 / 255.0, 32.0 / 255.0, 1.0]) {
        [light(color), light(light(color))]
    } else {
        [dark(color), light(color)]
    }
}

/// Relative luminance.
fn luminance([r, g, b, _]: [f32; 4]) -> f32 {
    let linear = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// Chromium's `Color::Dark`.
fn dark(color: [f32; 4]) -> [f32; 4] {
    let value = color[0].max(color[1]).max(color[2]);
    if value <= 0.33 {
        return [0.0, 0.0, 0.0, color[3]];
    }
    scale_rgb(color, (value - 0.33) / value)
}

/// Chromium's `Color::Light`.
fn light(color: [f32; 4]) -> [f32; 4] {
    let value = color[0].max(color[1]).max(color[2]);
    if value == 0.0 {
        let grey = 84.0 / 255.0;
        return [grey, grey, grey, color[3]];
    }
    scale_rgb(color, (value + 0.33).min(1.0) / value)
}

/// Scales the colour channels, truncating each to eight bits as Chromium does.
fn scale_rgb([r, g, b, a]: [f32; 4], multiplier: f32) -> [f32; 4] {
    let channel = |c: f32| (c * multiplier * 255.999_98).trunc().min(255.0) / 255.0;
    [channel(r), channel(g), channel(b), a]
}

pub(super) fn premul([r, g, b, a]: [f32; 4]) -> [f32; 4] {
    [r * a, g * a, b * a, a]
}

pub(super) fn dynamic(color: PaintColor) -> DynamicColor {
    color.dynamic()
}

pub(super) fn tag(space: ColorSpace) -> Tag {
    space.tag()
}

pub(super) fn hue(hue: HueInterpolation) -> HueDirection {
    match hue {
        HueInterpolation::Shorter => HueDirection::Shorter,
        HueInterpolation::Longer => HueDirection::Longer,
        HueInterpolation::Increasing => HueDirection::Increasing,
        HueInterpolation::Decreasing => HueDirection::Decreasing,
    }
}

pub(super) const RAMP_WIDTH: usize = 1024;

/// Samples the gradient into a ramp and returns the span of the gradient
/// line it covers. A repeating ramp spans one period, from its first stop
/// to its last. Any other ramp spans the whole gradient line as well, so it
/// carries the first stop's color before a hard stop at the first position,
/// which the shader's clamp at the ramp's first texel would otherwise lose.
pub(super) fn gradient_ramp(gradient: &Gradient) -> ([f32; 2], Vec<u8>) {
    let stops = &gradient.stops;
    let first = stops.first().map_or(0.0, |stop| stop.0);
    let last = stops.last().map_or(1.0, |stop| stop.0);
    let (first, last) = if gradient.repeating {
        (first, last)
    } else {
        (first.min(0.0), last.max(1.0))
    };
    let extent = last - first;
    let space = tag(gradient.interpolation);
    let hue = hue(gradient.hue);
    let mut bytes = Vec::with_capacity(RAMP_WIDTH * 4);
    for i in 0..RAMP_WIDTH {
        let t = first + extent * i as f32 / (RAMP_WIDTH - 1) as f32;
        let next = stops.partition_point(|stop| stop.0 <= t);
        let mut rgba = if next > 0 && next < stops.len() {
            let (a, from) = stops[next - 1];
            let (b, to) = stops[next];
            let progress = (t - a) / (b - a);
            let progress =
                gradient
                    .hints
                    .get(next - 1)
                    .copied()
                    .flatten()
                    .map_or(progress, |hint| {
                        let hint = ((hint - a) / (b - a)).clamp(1e-5, 1.0 - 1e-5);
                        progress.powf(0.5_f32.ln() / hint.ln())
                    });
            dynamic(from)
                .interpolate(dynamic(to), space, hue)
                .eval(progress)
                .convert(Tag::Srgb)
                .components
                .map(|x| x.clamp(0.0, 1.0))
        } else {
            stops
                .get(next.saturating_sub(1))
                .map_or([0.0; 4], |stop| srgb(stop.1))
        };
        if extent == 0.0 && gradient.repeating && stops.len() > 1 {
            let first = srgb(stops[0].1);
            rgba = std::array::from_fn(|i| (first[i] + rgba[i]) * 0.5);
        }
        bytes.extend(premul(rgba).map(|x| (x * 255.0).round() as u8));
    }
    ([first, extent], bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxreact_paint::GradientGeometry;
    use oxreact_types::Point;

    const GRAY: PaintColor = PaintColor::srgb([0.8, 0.8, 0.8, 1.0]);
    const CLEAR: PaintColor = PaintColor::srgb([0.0, 0.0, 0.0, 0.0]);

    fn gradient(stops: &[(f32, PaintColor)], repeating: bool) -> Gradient {
        Gradient {
            geometry: GradientGeometry::Linear {
                start: Point { x: 0.0, y: 0.0 },
                end: Point { x: 8.0, y: 0.0 },
            },
            interpolation: ColorSpace::Srgb,
            hue: HueInterpolation::Shorter,
            stops: stops.into(),
            repeating,
            hints: vec![None; stops.len()].into(),
        }
    }

    /// The ramp's premultiplied texel at a position along the gradient line.
    fn texel(range: [f32; 2], bytes: &[u8], t: f32) -> [u8; 4] {
        let index = ((t - range[0]) / range[1] * (RAMP_WIDTH - 1) as f32).round() as usize;
        bytes[index * 4..index * 4 + 4].try_into().unwrap()
    }

    #[test]
    fn pads_before_a_hard_stop_at_the_first_position_with_the_first_color() {
        // Monaco's diagonal fill: gray from 0 to 12.5%, clear, gray from 50% to 62.5%, clear.
        let (range, bytes) = gradient_ramp(&gradient(
            &[
                (0.125, GRAY),
                (0.125, CLEAR),
                (0.5, CLEAR),
                (0.5, GRAY),
                (0.625, GRAY),
                (0.625, CLEAR),
                (1.0, CLEAR),
            ],
            false,
        ));
        assert_eq!(range, [0.0, 1.0]);
        let gray = [204, 204, 204, 255];
        assert_eq!(texel(range, &bytes, 0.0), gray);
        assert_eq!(texel(range, &bytes, 0.1), gray);
        assert_eq!(texel(range, &bytes, 0.3), [0; 4]);
        assert_eq!(texel(range, &bytes, 0.55), gray);
        assert_eq!(texel(range, &bytes, 0.9), [0; 4]);

        // Every stop at one position splits the line between the outer colors.
        let (range, bytes) = gradient_ramp(&gradient(&[(0.5, GRAY), (0.5, CLEAR)], false));
        assert_eq!(texel(range, &bytes, 0.25), gray);
        assert_eq!(texel(range, &bytes, 0.75), [0; 4]);
    }

    #[test]
    fn bevel_colors_match_chromium() {
        let rgb = |r: u8, g: u8, b: u8| [r, g, b, 255].map(|c| f32::from(c) / 255.0);
        let bytes = |pair: [[f32; 4]; 2]| pair.map(|c| c.map(|x| (x * 255.0).round() as u8));
        // Measured in Chromium 159: the colour, then its dark and light sides.
        for (color, dark, light) in [
            ([0, 0, 0], [84, 84, 84], [168, 168, 168]),
            ([16, 16, 16], [100, 100, 100], [184, 184, 184]),
            ([31, 31, 31], [115, 115, 115], [199, 199, 199]),
            ([32, 32, 32], [116, 116, 116], [200, 200, 200]),
            ([33, 33, 33], [0, 0, 0], [117, 117, 117]),
            ([255, 255, 255], [171, 171, 171], [255, 255, 255]),
            ([0, 0, 128], [0, 0, 44], [0, 0, 212]),
            ([0, 85, 0], [0, 0, 0], [0, 169, 0]),
            ([64, 0, 0], [148, 0, 0], [233, 0, 0]),
            ([118, 118, 118], [33, 33, 33], [202, 202, 202]),
            ([51, 102, 204], [30, 60, 120], [63, 127, 255]),
            ([192, 255, 192], [129, 171, 129], [192, 255, 192]),
            ([255, 0, 0], [171, 0, 0], [255, 0, 0]),
        ] {
            let pair = bytes(bevel(rgb(color[0], color[1], color[2]), false));
            let expected = [dark, light].map(|[r, g, b]: [u8; 3]| [r, g, b, 255]);
            assert_eq!(pair, expected, "{color:?}");
        }
        // Alpha is kept, and `currentcolor` ignores the colour altogether.
        assert_eq!(bytes(bevel([0.2, 0.4, 0.8, 0.5], false))[0][3], 128);
        assert_eq!(
            bytes(bevel([1.0, 0.0, 0.0, 0.0], true)),
            [[154, 154, 154, 255], [238, 238, 238, 255]]
        );
    }

    #[test]
    fn a_repeating_ramp_spans_one_period() {
        let (range, _) = gradient_ramp(&gradient(&[(0.25, GRAY), (0.5, CLEAR)], true));
        assert_eq!(range, [0.25, 0.25]);
    }
}
