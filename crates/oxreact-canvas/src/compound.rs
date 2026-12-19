// SPDX-License-Identifier: MIT
//! Canvas paints the union of the subpaths in one stroke operation. Vello's
//! area AA integrates winding first, so a repeated half-pixel edge can turn
//! opaque. Resolve overlapping outlines to disjoint strips before that step.
//! Keep the brush, transforms, clips and compositing on the regular GPU path.

use vello::kurbo::{Affine, BezPath, PathEl, Point, Shape, Stroke, StrokeOpts, flatten, stroke};

// Limit both expansion and sweep work per draw. Dense intersections can
// produce quadratic arrangements. On any limit the caller draws the original
// stroke instead of submitting partial geometry.
const MAX_COMMANDS: usize = 128;
const MAX_EDGES: usize = 1024;
const MAX_WORK: usize = 32_768;
const MAX_OUTPUT: usize = 2048;

pub(super) fn outline(shape: &impl Shape, style: &Stroke, matrix: Affine) -> Option<BezPath> {
    let path = shape.as_path_slice()?;
    if path.len() > MAX_COMMANDS
        || !style.dash_pattern.is_empty()
        || !path.iter().skip(1).any(|e| matches!(e, PathEl::MoveTo(_)))
    {
        return None;
    }
    // Bound control coordinates, miters and magnification before curve
    // expansion. Leave closed contours and degenerate caps to Vello.
    let [a, b, c, d, _, _] = matrix.as_coeffs();
    // The largest singular value includes magnification due to skew.
    let scale = ((a + d).hypot(b - c) + (a - d).hypot(b + c)) * 0.5;
    if !(0.125..=16.).contains(&scale)
        || matrix.determinant().abs() < 0.125 * scale
        || !(0.25..=64.).contains(&style.width)
        || !(0.0..=32.).contains(&style.miter_limit)
        || !matrix.is_finite()
    {
        return None;
    }
    let bounded = |p: Point| p.x.abs().max(p.y.abs()) <= 16384. && p.is_finite();
    let mut last = None;
    let mut empty = false;
    for &el in path {
        if empty && matches!(el, PathEl::MoveTo(_)) {
            return None;
        }
        empty = matches!(el, PathEl::MoveTo(_));
        let end = el.end_point()?;
        if !bounded(end) || last == Some(end) && !matches!(el, PathEl::MoveTo(_)) {
            return None;
        }
        match el {
            PathEl::QuadTo(p, _) if !bounded(p) => return None,
            PathEl::CurveTo(p, q, _) if !bounded(p) || !bounded(q) => return None,
            _ => (),
        }
        last = Some(end);
    }
    if empty {
        return None;
    }
    // Allow 1/16 device pixel for each of expansion and flattening.
    let tolerance = 0.0625 / scale;
    let expanded = stroke(
        path.iter().copied(),
        style,
        &StrokeOpts::default(),
        tolerance,
    );
    if expanded.elements().len() > MAX_EDGES || !expanded.is_finite() {
        return None;
    }
    let mut edges = Vec::new();
    let mut start = Point::ORIGIN;
    let mut last = start;
    flatten(expanded, tolerance, |el| {
        if edges.len() > MAX_EDGES {
            return;
        }
        let end = match el {
            PathEl::MoveTo(p) => {
                start = p;
                last = p;
                return;
            }
            PathEl::LineTo(p) => p,
            PathEl::ClosePath => start,
            _ => unreachable!(),
        };
        if last.y < end.y {
            edges.push(Edge {
                a: last,
                b: end,
                dir: 1,
            });
        } else if last.y > end.y {
            edges.push(Edge {
                a: end,
                b: last,
                dir: -1,
            });
        }
        last = end;
    });
    if edges.len() > MAX_EDGES {
        return None;
    }
    sweep(&mut edges)
}

#[derive(Clone, Copy)]
struct Edge {
    a: Point,
    b: Point,
    dir: i32,
}
impl Edge {
    fn x(self, y: f64) -> f64 {
        self.a.x + (self.b.x - self.a.x) * ((y - self.a.y) / (self.b.y - self.a.y))
    }
}

#[derive(Default)]
struct Strip {
    left: Vec<Point>,
    right: Vec<Point>,
    edges: [usize; 2],
}

impl Strip {
    // Carry a strip across adjacent bands while both endpoints match.
    // Unrelated vertices elsewhere in the path need no extra GPU segments.
    fn extend(&mut self, edges: [usize; 2], start: [Point; 2], end: [Point; 2]) {
        for (i, side) in [&mut self.left, &mut self.right].into_iter().enumerate() {
            if side.is_empty() {
                side.push(start[i]);
            } else if self.edges[i] == edges[i] {
                side.pop();
            }
            side.push(end[i]);
        }
        self.edges = edges;
    }

    fn finish(self, out: &mut BezPath) -> Option<()> {
        if out.elements().len() + self.left.len() + self.right.len() + 1 > MAX_OUTPUT {
            return None;
        }
        out.move_to(self.left[0]);
        for p in self
            .left
            .into_iter()
            .skip(1)
            .chain(self.right.into_iter().rev())
        {
            out.line_to(p);
        }
        out.close_path();
        Some(())
    }
}

fn sweep(edges: &mut [Edge]) -> Option<BezPath> {
    edges.sort_unstable_by(|a, b| a.a.y.total_cmp(&b.a.y));
    let mut bands = Vec::new();
    let mut work = MAX_WORK;
    // Include every crossing so the order of the edges is fixed within a band.
    for (i, a) in edges.iter().enumerate() {
        bands.push(a.a.y);
        bands.push(a.b.y);
        for b in &edges[i + 1..] {
            if b.a.y >= a.b.y {
                break;
            }
            work = work.checked_sub(1)?;
            let y0 = b.a.y;
            let y1 = a.b.y.min(b.b.y);
            let d0 = a.x(y0) - b.x(y0);
            let d1 = a.x(y1) - b.x(y1);
            if d0 * d1 < 0. {
                bands.push(y0 + (y1 - y0) * (d0 / (d0 - d1)));
            }
        }
    }
    bands.sort_unstable_by(f64::total_cmp);
    bands.dedup();
    let mut out = BezPath::new();
    let mut active = Vec::<usize>::new();
    let mut previous = Vec::<Strip>::new();
    let mut next = Vec::new();
    let mut cursor = 0;
    let mut overlap = false;
    // Between crossings a transition from zero winding starts a filled
    // interval. Only the return to zero closes it, regardless of how many
    // intermediate subpaths overlap.
    for ys in bands.windows(2) {
        let (top, bottom) = (ys[0], ys[1]);
        let mid = (top + bottom) * 0.5;
        while cursor < edges.len() && edges[cursor].a.y <= top {
            active.push(cursor);
            cursor += 1;
        }
        active.retain(|&i| edges[i].b.y > top);
        work = work.checked_sub(active.len())?;
        active.sort_unstable_by(|&a, &b| edges[a].x(mid).total_cmp(&edges[b].x(mid)));
        let mut winding = 0i32;
        let mut left = 0;
        let mut previous_x = 0.0;
        for &right in &active {
            let x = edges[right].x(mid);
            overlap |= winding.abs() > 1 && x > previous_x;
            previous_x = x;
            if winding == 0 {
                left = right;
            }
            winding += edges[right].dir;
            if winding != 0 {
                continue;
            }
            let pair = [left, right];
            let start = pair.map(|i| Point::new(edges[i].x(top), top));
            let end = pair.map(|i| Point::new(edges[i].x(bottom), bottom));
            work = work.checked_sub(previous.len())?;
            let mut strip = previous
                .iter()
                .position(|s| s.left.last() == Some(&start[0]) && s.right.last() == Some(&start[1]))
                .map(|i| previous.swap_remove(i))
                .unwrap_or_default();
            strip.extend(pair, start, end);
            next.push(strip);
        }
        if winding != 0 {
            return None;
        }
        for strip in previous.drain(..) {
            strip.finish(&mut out)?;
        }
        std::mem::swap(&mut previous, &mut next);
    }
    for strip in previous {
        strip.finish(&mut out)?;
    }
    (overlap && !out.is_empty() && out.is_finite()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vello::kurbo::Cap;

    fn lines(pairs: &[([f64; 2], [f64; 2])]) -> BezPath {
        let mut path = BezPath::new();
        for &(a, b) in pairs {
            path.move_to((a[0], a[1]));
            path.line_to((b[0], b[1]));
        }
        path
    }

    #[test]
    fn repeated_subpaths_cover_the_same_area_in_both_directions() {
        let a = [0.5, 2.5];
        let b = [8.5, 2.5];
        for second in [(a, b), (b, a)] {
            let path = lines(&[(a, b), second]);
            let style = Stroke::new(2.).with_caps(Cap::Butt);
            let resolved = outline(&path, &style, Affine::IDENTITY).unwrap();
            assert_eq!(resolved.area().abs(), 16.);
            assert_eq!(resolved.winding(Point::new(3., 2.)).abs(), 1);
        }
    }

    #[test]
    fn crossing_edges_split_the_sweep_inside_a_band() {
        let path = lines(&[([1., 1.], [9., 9.]), ([1., 9.], [9., 1.])]);
        let style = Stroke::new(2f64.sqrt()).with_caps(Cap::Butt);
        // Two length 8*sqrt(2) lines with a square of area 2 in common.
        let resolved = outline(&path, &style, Affine::rotate(0.3)).unwrap();
        assert!((resolved.area().abs() - 30.).abs() < 1e-8);
        assert_eq!(resolved.winding(Point::new(5., 5.)).abs(), 1);
        assert_eq!(resolved.winding(Point::new(2., 5.)), 0);
    }

    #[test]
    fn crossing_and_touching_strips_match_the_union_of_stroked_segments() {
        let segments = [
            ([2., 1.], [7., 9.]),
            ([5., 9.], [2., 2.]),
            ([8., 5.], [1., 5.]),
            ([0., 0.], [9., 9.]),
            ([0., 2.], [9., 2.]),
            ([0., 4.], [9., 4.]),
        ];
        let style = Stroke::new(2.).with_caps(Cap::Butt);
        let path = outline(&lines(&segments), &style, Affine::IDENTITY).unwrap();
        for y in 0..40 {
            for x in 0..40 {
                let point = Point::new(x as f64 * 0.25 + 0.07, y as f64 * 0.25 + 0.13);
                let inside = segments.iter().any(|&([x0, y0], [x1, y1])| {
                    let delta = point - Point::new(x0, y0);
                    let v = Point::new(x1, y1) - Point::new(x0, y0);
                    (0.0..=v.hypot2()).contains(&delta.dot(v)) && delta.cross(v).abs() <= v.hypot()
                });
                assert_eq!(path.winding(point).abs(), i32::from(inside), "{point:?}");
            }
        }
    }

    #[test]
    fn unsupported_or_expensive_paths_keep_the_existing_draw() {
        let ab = ([0., 1.], [9., 1.]);
        let style = Stroke::new(2.).with_caps(Cap::Butt);
        let repeated = lines(&[ab, ab]);
        let mut dashed = style.clone();
        dashed.dash_pattern.push(2.);
        assert!(outline(&repeated, &dashed, Affine::IDENTITY).is_none());
        assert!(outline(&repeated, &style, Affine::scale(0.)).is_none());
        for path in [
            lines(&[ab]),
            lines(&[ab, ([0., 4.], [9., 4.])]),
            lines(&[ab, ([1., 1.], [1., 1.])]),
            lines(&[ab, ([0., 1.], [f64::INFINITY, 1.])]),
            lines(&[ab; MAX_COMMANDS]),
        ] {
            assert!(outline(&path, &style, Affine::IDENTITY).is_none());
        }
        let mut closed = repeated;
        closed.close_path();
        assert!(outline(&closed, &style, Affine::IDENTITY).is_none());
        let mut dense = vec![
            Edge {
                a: Point::ORIGIN,
                b: Point::new(1., 1.),
                dir: 1
            };
            MAX_EDGES
        ];
        assert!(sweep(&mut dense).is_none());
    }
}
