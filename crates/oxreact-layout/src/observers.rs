// SPDX-License-Identifier: MIT

use std::time::{Duration, Instant};

use oxreact_types::{
    NodeId, Rect, Size,
    engine::{
        CssLength, IntersectionClip, IntersectionEmbedding, IntersectionEntry, IntersectionOptions,
        LogicalSize, ResizeBox, ResizeDelivery, ResizeEntry,
    },
    fragment::{DisplayKind, Fragment, FragmentKind, PositionKind},
};

use crate::{
    fragments::inset,
    query::{Geometry, bounding},
};

#[derive(Default)]
pub(crate) struct Observers {
    pub resize: Vec<ResizeObservation>,
    pub intersection: Vec<IntersectionObservation>,
}

pub(crate) struct ResizeObservation {
    pub observer: u32,
    pub target: NodeId,
    pub kind: ResizeBox,
    pub last: Option<LogicalSize>,
}

pub(crate) struct IntersectionObservation {
    pub observer: u32,
    pub target: NodeId,
    pub options: IntersectionOptions,
    pub last: Option<(usize, bool)>,
}

impl Observers {
    pub fn observe_resize(&mut self, observer: u32, target: NodeId, kind: ResizeBox) {
        if let Some(entry) = self
            .resize
            .iter_mut()
            .find(|r| r.observer == observer && r.target == target)
        {
            if entry.kind != kind {
                entry.kind = kind;
                entry.last = None;
            }
        } else {
            self.resize.push(ResizeObservation {
                observer,
                target,
                kind,
                last: None,
            });
        }
    }

    pub fn observe_intersection(
        &mut self,
        observer: u32,
        target: NodeId,
        mut options: IntersectionOptions,
    ) {
        if self
            .intersection
            .iter()
            .any(|r| r.observer == observer && r.target == target)
        {
            return;
        }
        options
            .thresholds
            .retain(|value| (0.0..=1.0).contains(value));
        options.thresholds.sort_by(f64::total_cmp);
        self.intersection.push(IntersectionObservation {
            observer,
            target,
            options,
            last: None,
        });
    }

    pub fn forget(&mut self, node: NodeId) {
        self.resize.retain(|r| r.target != node);
        self.intersection
            .retain(|r| r.target != node && r.options.root != Some(node));
    }

    pub fn resize_entries(
        &mut self,
        geometry: &Geometry<'_>,
        scale: f64,
        deeper_than: u32,
    ) -> ResizeDelivery {
        let mut delivery = ResizeDelivery {
            next_depth: u32::MAX,
            ..Default::default()
        };
        for observation in &mut self.resize {
            let target = observation.target;
            let mut depth = 0;
            let mut last = Some(target);
            while let Some(node) = last {
                depth += 1;
                last = geometry.document.flat_parent(node);
            }
            let vertical = geometry
                .document
                .computed_style(target)
                .is_some_and(|css| css.writing_mode.is_vertical());
            let logical = |size: Size| {
                let (inline_size, block_size) = if vertical {
                    (size.height, size.width)
                } else {
                    (size.width, size.height)
                };
                LogicalSize {
                    inline_size: f64::from(inline_size),
                    block_size: f64::from(block_size),
                }
            };
            let fragment = geometry
                .boxes(target)
                .find(|f| f.kind.is_replaced() || f.style.stacking.display != DisplayKind::Inline);
            let content = fragment.map_or_else(Rect::default, |f| {
                let inner = inset(inset(f.border_box, f.border), f.padding);
                f.scroll.map_or(inner, |scroll| inset(inner, scroll.gutter))
            });
            let border = fragment.map_or_else(Size::default, |f| f.border_box.size);
            let device = |coordinate| (f64::from(coordinate) * scale).round();
            let device_content = Size {
                width: (device(content.max_x()) - device(content.origin.x)) as f32,
                height: (device(content.max_y()) - device(content.origin.y)) as f32,
            };
            let [content_size, border_size, device_size] =
                [content.size, border, device_content].map(logical);
            let size = match observation.kind {
                ResizeBox::ContentBox => content_size,
                ResizeBox::BorderBox => border_size,
                ResizeBox::DevicePixelContentBox => device_size,
            };
            if observation.last == Some(size) {
                continue;
            }
            if depth <= deeper_than {
                delivery.skipped = true;
                continue;
            }
            observation.last = Some(size);
            delivery.next_depth = delivery.next_depth.min(depth);
            let content_rect = fragment.map_or_else(Rect::default, |f| {
                Rect::new(
                    f.padding.left,
                    f.padding.top,
                    content.size.width,
                    content.size.height,
                )
            });
            delivery.entries.push(ResizeEntry {
                observer: observation.observer,
                target,
                depth,
                content_rect,
                content_box: vec![content_size],
                border_box: vec![border_size],
                device_pixel_content_box: vec![device_size],
            });
        }
        if delivery.entries.is_empty() {
            delivery.next_depth = deeper_than;
        }
        delivery
    }

    pub fn intersection_entries(
        &mut self,
        geometry: &Geometry<'_>,
        origin: Instant,
        now: Instant,
        ancestors: &[IntersectionEmbedding],
    ) -> Vec<IntersectionEntry> {
        let time = now.saturating_duration_since(origin);
        self.intersection
            .iter_mut()
            .filter_map(|observation| {
                let entry = intersect(geometry, observation, time, ancestors);
                let index = observation
                    .options
                    .thresholds
                    .partition_point(|value| *value <= entry.ratio);
                let state = (index, entry.is_intersecting);
                (observation.last.replace(state) != Some(state)).then_some(entry)
            })
            .collect()
    }
}

fn intersect(
    geometry: &Geometry<'_>,
    observation: &IntersectionObservation,
    time: Duration,
    ancestors: &[IntersectionEmbedding],
) -> IntersectionEntry {
    let target = observation.target;
    let root = explicit_root(geometry, observation.options.root);
    let outer = if observation.options.root.is_none() {
        ancestors
    } else {
        &[]
    };
    let root_bounds = if let Some(last) = outer.last() {
        Some(expand(
            last.parent_viewport,
            observation.options.root_margin,
        ))
    } else {
        root.map(|root| {
            let bounds = root_clip(root);
            let rect = geometry.client_rect(root, bounds);
            expand(rect, observation.options.root_margin)
        })
    };
    let mut bounds = Rect::default();
    let mut intersection = Rect::default();
    let mut is_intersecting = false;
    if let (Some(root), Some(clip)) = (root, root_bounds) {
        let boxes: Vec<_> = geometry.boxes(target).collect();
        let eligible = |fragment: &&Fragment| {
            root.kind == FragmentKind::Viewport || establishes_boundary(geometry, fragment, root)
        };
        let targets: Vec<_> = boxes.into_iter().filter(eligible).collect();
        bounds = bounding(
            targets
                .iter()
                .map(|f| geometry.client_rect(f, f.border_box)),
        );
        let mut visible = targets
            .into_iter()
            .filter_map(|fragment| {
                let rect = geometry.client_rect(fragment, fragment.border_box);
                let rect = clip_ancestors(geometry, fragment, root, rect)?;
                if outer.is_empty() {
                    return overlap(rect, clip);
                }
                let local = overlap(rect, root_clip(root))?;
                through_embeddings(local, outer, clip)
            })
            .peekable();
        is_intersecting = visible.peek().is_some();
        intersection = bounding(visible);
    }
    let area = |rect: Rect| f64::from(rect.size.width) * f64::from(rect.size.height);
    let ratio = if area(bounds) > 0.0 {
        (area(intersection) / area(bounds)).min(1.0)
    } else {
        u8::from(is_intersecting).into()
    };
    IntersectionEntry {
        observer: observation.observer,
        target,
        time,
        root_bounds,
        bounds,
        intersection,
        ratio,
        is_intersecting,
    }
}

type Transform = euclid::default::Transform3D<f32>;

pub(crate) fn embedding(geometry: &Geometry<'_>, owner: NodeId) -> IntersectionEmbedding {
    let root = geometry.viewport();
    let mut embedding = IntersectionEmbedding {
        to_parent: Transform::identity().to_arrays(),
        viewport: None,
        overflow: Vec::new(),
        parent_viewport: root_clip(root),
    };
    if let Some((frame, content)) = geometry
        .boxes(owner)
        .find_map(|f| Some((f, f.embedded_viewport()?)))
    {
        embedding.viewport = Some(Rect::new(0., 0., content.size.width, content.size.height));
        embedding.to_parent = Transform::translation(content.origin.x, content.origin.y, 0.)
            .then(&geometry.client_plane(frame))
            .to_arrays();
        let fixed_to_viewport = frame.style.stacking.position == PositionKind::Fixed
            && frame.containing_block == Some(root.id);
        if !fixed_to_viewport {
            embedding.overflow = geometry
                .ancestors(frame)
                .take_while(|f| f.id != root.id)
                .filter_map(|ancestor| {
                    let scroll = ancestor.scroll.filter(|s| s.clip_x || s.clip_y)?;
                    Some(IntersectionClip {
                        rect: scroll.scrollport,
                        axes: [scroll.clip_x, scroll.clip_y],
                        to_parent: geometry.client_plane(ancestor).to_arrays(),
                    })
                })
                .collect();
        }
    }
    embedding
}

fn through_embeddings(
    local: Rect,
    ancestors: &[IntersectionEmbedding],
    root: Rect,
) -> Option<Rect> {
    let mut polygon = vec![
        euclid::point2(local.origin.x, local.origin.y),
        euclid::point2(local.max_x(), local.origin.y),
        euclid::point2(local.max_x(), local.max_y()),
        euclid::point2(local.origin.x, local.max_y()),
    ];
    let mut world = Transform::identity();
    for ancestor in ancestors {
        let transform = Transform::from_arrays(ancestor.to_parent);
        clip_polygon(&mut polygon, ancestor.viewport?, [true; 2]);
        project_points(&mut polygon, transform)?;
        world = world.then(&transform);
        for clip in &ancestor.overflow {
            let space = Transform::from_arrays(clip.to_parent);
            project_points(&mut polygon, space.inverse()?)?;
            clip_polygon(&mut polygon, clip.rect, clip.axes);
            project_points(&mut polygon, space)?;
        }
        if polygon.is_empty() {
            return None;
        }
    }
    clip_polygon(&mut polygon, root, [true; 2]);
    if polygon.is_empty() {
        return None;
    }
    // The intersection is a rectangle in root space. Chromium maps its
    // enclosing rectangle back to the observed document for intersectionRect.
    let bounds = euclid::default::Box2D::from_points(polygon).to_rect();
    let local = world.inverse()?.outer_transformed_rect(&bounds)?;
    Some(Rect::new(
        local.origin.x,
        local.origin.y,
        local.size.width,
        local.size.height,
    ))
}

fn project_points(
    points: &mut [euclid::default::Point2D<f32>],
    transform: Transform,
) -> Option<()> {
    for p in points {
        *p = transform.transform_point2d(*p)?;
    }
    Some(())
}

/// Clip all four half-planes, retaining edge contact for isIntersecting.
fn clip_polygon(points: &mut Vec<euclid::default::Point2D<f32>>, clip: Rect, axes: [bool; 2]) {
    for (x_axis, boundary, upper) in [
        (true, clip.origin.x, false),
        (true, clip.max_x(), true),
        (false, clip.origin.y, false),
        (false, clip.max_y(), true),
    ] {
        if !axes[usize::from(!x_axis)] {
            continue;
        }
        let Some(mut prev) = points.last().copied() else {
            return;
        };
        let distance = |p: euclid::default::Point2D<f32>| {
            let coord = if x_axis { p.x } else { p.y };
            if upper {
                boundary - coord
            } else {
                coord - boundary
            }
        };
        let mut prev_dist = distance(prev);
        let mut output = Vec::with_capacity(points.len() + 1);
        for next in points.drain(..) {
            let next_dist = distance(next);
            if (prev_dist >= 0.) != (next_dist >= 0.) {
                output.push(prev.lerp(next, prev_dist / (prev_dist - next_dist)));
            }
            if next_dist >= 0. {
                output.push(next);
            }
            prev = next;
            prev_dist = next_dist;
        }
        *points = output;
    }
}

fn explicit_root<'a>(geometry: &Geometry<'a>, root: Option<NodeId>) -> Option<&'a Fragment> {
    match root {
        Some(root) if root != geometry.document.root() => geometry.boxes(root).next(),
        _ => geometry.tree.nodes.get(&geometry.tree.root),
    }
}

fn establishes_boundary(geometry: &Geometry<'_>, target: &Fragment, root: &Fragment) -> bool {
    if target.id == root.id {
        return false;
    }
    let parent = |f: &Fragment| {
        if matches!(
            f.style.stacking.position,
            PositionKind::Absolute | PositionKind::Fixed
        ) {
            f.containing_block
        } else {
            f.parent
        }
        .and_then(|id| geometry.tree.nodes.get(&id))
    };
    std::iter::successors(parent(target), |fragment| parent(fragment)).any(|f| f.id == root.id)
}

fn root_clip(root: &Fragment) -> Rect {
    root.scroll
        .filter(|s| s.clip_x || s.clip_y)
        .map_or(root.border_box, |s| s.scrollport)
}

fn clip_ancestors(
    geometry: &Geometry<'_>,
    fragment: &Fragment,
    root: &Fragment,
    mut rect: Rect,
) -> Option<Rect> {
    if fragment.style.stacking.position == PositionKind::Fixed
        && fragment.containing_block == Some(geometry.tree.root)
    {
        return Some(rect);
    }
    for parent in geometry.ancestors(fragment).take_while(|f| f.id != root.id) {
        if let Some(scroll) = parent.scroll.filter(|s| s.clip_x || s.clip_y) {
            let port = geometry.client_rect(parent, scroll.scrollport);
            let clip = Rect::new(
                if scroll.clip_x {
                    port.origin.x
                } else {
                    rect.origin.x
                },
                if scroll.clip_y {
                    port.origin.y
                } else {
                    rect.origin.y
                },
                if scroll.clip_x {
                    port.size.width
                } else {
                    rect.size.width
                },
                if scroll.clip_y {
                    port.size.height
                } else {
                    rect.size.height
                },
            );
            rect = overlap(rect, clip)?;
        }
    }
    Some(rect)
}

fn expand(rect: Rect, margin: [CssLength; 4]) -> Rect {
    let [top, right, bottom, left] = margin.map(|length| match length {
        CssLength::Px(px) => px as f32,
        CssLength::Percent(p) => rect.size.width * (p / 100.0) as f32,
    });
    Rect::new(
        rect.origin.x - left,
        rect.origin.y - top,
        (rect.size.width + left + right).max(0.0),
        (rect.size.height + top + bottom).max(0.0),
    )
}

fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.origin.x.max(b.origin.x);
    let y = a.origin.y.max(b.origin.y);
    let width = a.max_x().min(b.max_x()) - x;
    let height = a.max_y().min(b.max_y()) - y;
    (width >= 0.0 && height >= 0.0).then(|| Rect::new(x, y, width, height))
}
