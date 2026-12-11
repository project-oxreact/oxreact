// SPDX-License-Identifier: MIT
//! A frame flattens its contents onto its CSS plane. Compose that plane with
//! each ancestor before projecting the four corners of a bounds rectangle.

use oxreact_types::a11y::accesskit::{Affine, Point, Rect};

#[derive(Clone, Copy, Debug)]
pub(super) struct Plane([[f64; 3]; 3]);

impl Plane {
    pub(super) fn inset(y: f32) -> Self {
        Self([[1., 0., 0.], [0., 1., 0.], [0., y.into(), 1.]])
    }

    pub(super) fn embed(self, m: [[f32; 4]; 4]) -> Self {
        let rows = [0, 1, 3].map(|i| [0, 1, 3].map(|j| f64::from(m[i][j])));
        Self(std::array::from_fn(|i| {
            std::array::from_fn(|j| (0..3).map(|k| rows[i][k] * self.0[k][j]).sum())
        }))
    }

    pub(super) fn affine(self) -> Option<Affine> {
        let m = self.0;
        (m[0][2] == 0. && m[1][2] == 0. && m[2][2] > 0.).then(|| {
            Affine::new([m[0][0], m[0][1], m[1][0], m[1][1], m[2][0], m[2][1]].map(|v| v / m[2][2]))
        })
    }
    pub(super) fn rect(self, rect: Rect) -> Option<Rect> {
        if let Some(affine) = self.affine() {
            return Some(affine.transform_rect_bbox(rect));
        }
        let m = self.0;
        let corners = [
            (rect.x0, rect.y0),
            (rect.x1, rect.y0),
            (rect.x1, rect.y1),
            (rect.x0, rect.y1),
        ]
        .map(|(x, y)| {
            let at = |j: usize| x * m[0][j] + y * m[1][j] + m[2][j];
            [at(0), at(1), at(2)]
        });
        // Clip at the near plane before perspective division, including a
        // quad that crosses the viewer instead of losing all four bounds.
        let mut bounds: Option<Rect> = None;
        let mut include = |p: [f64; 3]| {
            let pt = Point::new(p[0] / p[2], p[1] / p[2]);
            bounds = Some(bounds.map_or(Rect::from_points(pt, pt), |r| r.union_pt(pt)));
        };
        const NEAR: f64 = 1e-7;
        for i in 0..4 {
            let a = corners[i];
            let b = corners[(i + 1) % 4];
            if a[2] >= NEAR {
                include(a);
            }
            if (a[2] >= NEAR) != (b[2] >= NEAR) {
                let t = (NEAR - a[2]) / (b[2] - a[2]);
                include([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]), NEAR]);
            }
        }
        bounds
    }
}
