// SPDX-License-Identifier: MIT

use std::sync::Arc;

use vello::{
    kurbo::{Affine, Cap, CubicBez, ParamCurve, PathEl, Point, QuadBez, Rect, Shape, Stroke},
    peniko::{Blob, Brush, ImageAlphaType, ImageData, ImageFormat},
};

/// Draw a small axis-aligned path sprite using device-space hairline
/// coverage. The caller retains the original stroke for unsupported paths.
pub fn draw_hairline(
    scene: &mut vello::Scene,
    path: &vello::kurbo::BezPath,
    outline: &Stroke,
    transform: Affine,
    brush: &Brush,
    size: [u32; 2],
) -> bool {
    let [a, b, c, d, _, _] = transform.as_coeffs();
    if b != 0.0
        || c != 0.0
        || a != d
        || a <= 0.0
        || !outline.width.is_finite()
        || outline.width <= 0.0
        || path.elements().len() > 128
        || !path.is_finite()
        || outline.start_cap != outline.end_cap
    {
        return false;
    }
    // Keep the allocation bounded independently of the containing atlas.
    // Leave zero-length dots to the stroker so it can draw the exact cap.
    let bounds = transform.transform_rect_bbox(path.bounding_box());
    if !bounds.is_finite()
        || bounds.width().max(bounds.height()) > 64.0
        || bounds.width().max(bounds.height()) <= 0.0
        || path
            .elements()
            .windows(2)
            .any(|pair| matches!(pair[1], PathEl::LineTo(p) if pair[0].end_point() == Some(p)))
    {
        return false;
    }
    let Some((image, position)) = rasterize(path, outline, transform, brush, 1.0, size) else {
        return false;
    };
    scene.draw_image(
        super::image_brush(&image, vello::peniko::ImageQuality::Low, 1.0),
        position,
    );
    true
}

/// Anti-aliased hairlines use device-space coverage along the minor
/// axis. Widening them to a filled stroke adds too much ink to diagonal lines.
pub(crate) fn rasterize(
    shape: &impl Shape,
    outline: &Stroke,
    transform: Affine,
    brush: &Brush,
    alpha: f32,
    size: [u32; 2],
) -> Option<(ImageData, Affine)> {
    let Brush::Solid(color) = brush else {
        return None;
    };
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let width_x = outline.width * a.hypot(b);
    let width_y = outline.width * c.hypot(d);
    if !transform.is_finite() || width_x > 1.0 || width_y > 1.0 || !outline.dash_pattern.is_empty()
    {
        return None;
    }
    let [width, height] = size.map(f64::from);
    let bounds = transform
        .transform_rect_bbox(shape.bounding_box())
        .inflate(1.0, 1.0);
    if !bounds.is_finite() {
        return None;
    }
    let rect = Rect::new(
        bounds.x0.floor(),
        bounds.y0.floor(),
        bounds.x1.ceil(),
        bounds.y1.ceil(),
    )
    .intersect(Rect::new(0.0, 0.0, width, height));
    let width = rect.width() as u32;
    let height = rect.height() as u32;
    if width == 0 || height == 0 {
        return None;
    }

    let rgba = color
        .multiply_alpha(alpha * ((width_x + width_y) * 0.5) as f32)
        .to_rgba8();
    let [red, green, blue, opacity] = rgba.to_u8_array();
    let len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    pixels.resize(len, 0u8);
    let mut previous = Point::ORIGIN;
    let mut start = Point::ORIGIN;
    let render_transform = Affine::translate((-rect.x0, -rect.y0)) * transform;
    let mut draw = |from: Point, to: Point| {
        // Canvas hairlines place segment endpoints on a 1/64px grid.
        let snap = |p: Point| Point::new((p.x * 64.0).floor() / 64.0, (p.y * 64.0).floor() / 64.0);
        let (from, to) = (snap(from), snap(to));
        if from == to {
            return;
        }
        antialias(from, to, [width, height], |x, y, cover| {
            let at = (y as usize * width as usize + x as usize) * 4;
            let incoming = (cover * f64::from(opacity)).round() as u32;
            if incoming == 0 {
                return;
            }
            let existing = u32::from(pixels[at + 3]);
            let opacity = incoming + (existing * (255 - incoming) + 127) / 255;
            pixels[at..at + 4].copy_from_slice(&[red, green, blue, opacity as u8]);
        });
    };

    // A unit square cap extends half a pixel. An equivalent round cap
    // covers the area of a radius-1/2 semicircle, pi/8. Only extend the
    // first and last segments of an open contour.
    let cap = match outline.start_cap {
        Cap::Butt => 0.0,
        Cap::Square => 0.5,
        Cap::Round => std::f64::consts::FRAC_PI_8,
    };
    let mut pending = Vec::new();
    let flush =
        |points: &mut Vec<(Point, Point)>, closed: bool, draw: &mut dyn FnMut(Point, Point)| {
            let n = points.len();
            for (i, (mut from, mut to)) in points.drain(..).enumerate() {
                if !closed && from != to {
                    let delta = (to - from).normalize() * cap;
                    if i == 0 {
                        from -= delta;
                    }
                    if i + 1 == n {
                        to += delta;
                    }
                }
                draw(from, to);
            }
        };
    let elements = shape
        .path_elements(0.1)
        .map(|element| render_transform * element);
    for element in elements {
        let mut line = |from, to| {
            if cap == 0.0 {
                draw(from, to);
            } else if from != to {
                pending.push((from, to));
            }
        };
        match element {
            PathEl::MoveTo(p) => {
                flush(&mut pending, false, &mut draw);
                start = p;
            }
            PathEl::LineTo(p) => line(previous, p),
            PathEl::QuadTo(control, end) => {
                let deviation = control - previous.midpoint(end);
                let distance = deviation.x.abs().max(deviation.y.abs());
                curve_lines(
                    QuadBez::new(previous, control, end),
                    distance,
                    0.5,
                    5,
                    &mut line,
                );
            }
            PathEl::CurveTo(first, second, end) => {
                let a = first - previous.lerp(end, 1.0 / 3.0);
                let b = second - previous.lerp(end, 2.0 / 3.0);
                let distance = a.x.abs().max(a.y.abs()).max(b.x.abs()).max(b.y.abs());
                curve_lines(
                    CubicBez::new(previous, first, second, end),
                    distance,
                    0.125,
                    9,
                    &mut line,
                );
            }
            PathEl::ClosePath => {
                line(previous, start);
                flush(&mut pending, true, &mut draw);
            }
        }
        if pending.len() > 1024 {
            return None;
        }
        previous = element.end_point().unwrap_or(start);
    }
    flush(&mut pending, false, &mut draw);
    let image = ImageData {
        data: Blob::new(Arc::new(pixels)),
        format: ImageFormat::Rgba8,
        alpha_type: ImageAlphaType::Alpha,
        width,
        height,
    };
    Some((image, Affine::translate((rect.x0, rect.y0))))
}

fn curve_lines(
    curve: impl ParamCurve,
    distance: f64,
    mut tolerance: f64,
    limit: u32,
    line: &mut impl FnMut(Point, Point),
) {
    // Halving a curve interval quarters its deviation from the chord.
    // Use evenly spaced samples so adjacent portions have the same coverage.
    let mut count = 1;
    for _ in 0..limit {
        if distance < tolerance {
            break;
        }
        count *= 2;
        tolerance *= 4.0;
    }
    let mut previous = curve.start();
    for i in 1..=count {
        let next = curve.eval(f64::from(i) / f64::from(count));
        line(previous, next);
        previous = next;
    }
}

fn antialias(from: Point, to: Point, size: [u32; 2], mut plot: impl FnMut(u32, u32, f64)) {
    let vertical = (to.y - from.y).abs() > (to.x - from.x).abs();
    let axes = |p: Point| if vertical { [p.y, p.x] } else { [p.x, p.y] };
    let mut from = axes(from);
    let mut to = axes(to);
    if from[0] > to[0] {
        std::mem::swap(&mut from, &mut to);
    }
    let [major, minor] = if vertical { [size[1], size[0]] } else { size };
    let slope = (to[1] - from[1]) / (to[0] - from[0]);
    let first = from[0].floor().clamp(0.0, f64::from(major)) as u32;
    let last = to[0].ceil().clamp(0.0, f64::from(major)) as u32;
    for col in first..last {
        let col_x = f64::from(col);
        let cap = (col_x + 1.0).min(to[0]) - col_x.max(from[0]);
        let row = from[1] + (col_x + 0.5 - from[0]) * slope - 0.5;
        let lo = row.floor();
        let mix = row - lo;
        for (row, weight) in [(lo, 1.0 - mix), (lo + 1.0, mix)] {
            if row >= 0.0 && row < f64::from(minor) {
                let row = row as u32;
                let (x, y) = if vertical { (row, col) } else { (col, row) };
                plot(x, y, cap * weight);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprite_strokes_fall_back_for_dots_dashes_and_large_geometry() {
        use vello::{kurbo::BezPath, peniko::Color};
        let accepts = |end, stroke: &Stroke| {
            let mut path = BezPath::new();
            path.move_to((2.0, 3.5));
            path.line_to((end, 3.5));
            draw_hairline(
                &mut vello::Scene::new(),
                &path,
                stroke,
                Affine::IDENTITY,
                &Color::BLACK.into(),
                [256, 256],
            )
        };
        let simple = Stroke::new(1.0).with_caps(Cap::Round);
        assert!(accepts(9.0, &simple));
        assert!(!accepts(2.0, &simple));
        assert!(!accepts(120.0, &simple));
        assert!(!accepts(9.0, &Stroke::new(1.1)));
        assert!(!accepts(9.0, &simple.with_dashes(0.0, [1.0, 2.0])));
    }

    #[test]
    fn closed_contours_ignore_open_path_caps() {
        use vello::{kurbo::BezPath, peniko::Color};
        let mut path = BezPath::new();
        path.move_to((2.0, 2.5));
        path.line_to((6.0, 2.5));
        path.line_to((3.0, 5.5));
        path.close_path();
        let mask = |cap| {
            rasterize(
                &path,
                &Stroke::new(1.0).with_caps(cap),
                Affine::IDENTITY,
                &Color::BLACK.into(),
                1.0,
                [8, 8],
            )
            .unwrap()
            .0
            .data
        };
        assert_eq!(mask(Cap::Round).data(), mask(Cap::Butt).data());
        assert_eq!(mask(Cap::Square).data(), mask(Cap::Butt).data());
    }

    #[test]
    fn samples_a_diagonal_on_its_major_axis() {
        let mut samples = Vec::new();
        antialias(
            Point::new(0.5, 0.5),
            Point::new(3.5, 3.5),
            [4, 4],
            |x, y, a| {
                if a > 0.0 {
                    samples.push((x, y, a));
                }
            },
        );
        assert_eq!(
            samples,
            [(0, 0, 0.5), (1, 1, 1.0), (2, 2, 1.0), (3, 3, 0.5)]
        );
    }

    #[test]
    fn interpolates_a_fractional_minor_axis_and_clips_endpoints() {
        let mut samples = Vec::new();
        antialias(
            Point::new(-2.0, 1.25),
            Point::new(1.5, 1.25),
            [2, 3],
            |x, y, a| {
                samples.push((x, y, a));
            },
        );
        assert_eq!(
            samples,
            [(0, 0, 0.25), (0, 1, 0.75), (1, 0, 0.125), (1, 1, 0.375)]
        );
    }
}
