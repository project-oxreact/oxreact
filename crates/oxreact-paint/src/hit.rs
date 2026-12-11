// SPDX-License-Identifier: MIT

use std::{collections::BTreeMap, sync::Arc, time::Instant};

use kurbo::Shape;
use oxreact_types::{
    DocumentId, DocumentNode, NodeId, Point, Rect, Size,
    fragment::Cursor,
    host::ListenerFlags,
    render::{FrameId, Viewport},
};

use crate::{
    ClipId, ClipShape, CommittedFrame, FillRule, Matrix, PropertyRefs, PropertyTrees, RoundedRect,
    input::MirrorRead,
    properties::{StickyNode, multiply, translation},
};

#[derive(Clone, Debug, Default)]
pub struct HitTestTree {
    /// Outside presses dismiss this presented menu before any app scrollbar default.
    pub active_menu: Option<DocumentId>,
    pub(crate) document_spaces: Arc<BTreeMap<DocumentId, crate::TransformId>>,
    pub(crate) document_clips: Arc<BTreeMap<DocumentId, ClipId>>,
    /// Back-to-front CSS paint order.
    pub regions: Arc<[HitRegion]>,
}

impl HitTestTree {
    pub fn contains_document(&self, document: DocumentId) -> bool {
        self.document_spaces.contains_key(&document)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HitRegion {
    pub document: oxreact_types::DocumentId,
    pub target: NodeId,
    pub props: PropertyRefs,
    pub shape: RoundedRect,
    pub cursor: Cursor,
    pub pointer_events: bool,
    pub listeners: ListenerFlags,
    pub scroll_chain: Box<[DocumentNode]>,
    pub scrollbar: Option<ScrollbarRegion>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollbarRegion {
    pub scroll: crate::ScrollId,
    pub bar: crate::Scrollbar,
    pub viewport: bool,
}

#[derive(Debug)]
pub struct ScrollbarHit<'a> {
    pub target: NodeId,
    pub node: &'a crate::ScrollNode,
    pub axis: Option<crate::ScrollAxis>,
    pub part: Option<oxreact_types::fragment::ScrollbarPart>,
    pub local: Point,
    pub geometry: Option<crate::ScrollbarGeometry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub document: oxreact_types::DocumentId,
    pub local: Point,
    pub target: NodeId,
    pub cursor: Cursor,
    pub listeners: ListenerFlags,
    pub scroll_chain: Box<[DocumentNode]>,
}

#[derive(Debug)]
pub struct HitSnapshot {
    pub frame: FrameId,
    pub viewport: Viewport,
    pub regions: HitTestTree,
    pub resolved: Arc<ResolvedHitProperties>,
    pub scrolls: Box<[crate::ScrollNode]>,
    pub sampled_at: Option<Instant>,
}

impl oxreact_types::render::InputCoordinates for HitSnapshot {
    fn document_point(&self, document: DocumentId, window: Point) -> Option<Point> {
        HitSnapshot::document_point(self, document, window)
    }
}

impl HitSnapshot {
    /// Resolve the same transforms and scroll offsets used to render the frame.
    pub fn new(committed: &CommittedFrame) -> Self {
        Self {
            frame: committed.id,
            viewport: committed.viewport,
            regions: committed.frame.hit_test.clone(),
            resolved: Arc::new(ResolvedHitProperties::new(&committed.frame.property_trees)),
            scrolls: committed.frame.property_trees.scrolls.clone(),
            sampled_at: None,
        }
    }
    /// Convert any window CSS point to a presented document's viewport, including
    /// coalesced samples and captured pointers outside the iframe's hit region.
    pub fn document_point(&self, document: DocumentId, css: Point) -> Option<Point> {
        let space = self.regions.document_spaces.get(&document)?;
        self.resolved.inverse[space.0 as usize]?.project(css)
    }

    /// Convert a point in `document`'s viewport CSS space into window CSS space.
    pub fn document_to_window(&self, document: DocumentId, local: Point) -> Option<Point> {
        let space = self.regions.document_spaces.get(&document)?;
        project_point(local, self.resolved.world[space.0 as usize])
    }

    /// Visible rectangle of `document` in its own viewport CSS space, clipped
    /// by the window viewport, its embedding iframe content box, and every
    /// ancestor clip along the frame chain.
    pub fn document_visible_rect(&self, document: DocumentId) -> Option<Rect> {
        let space = self.regions.document_spaces.get(&document)?;
        let inverse = self.resolved.inverse[space.0 as usize]?;
        let mut visible = Rect::new(0.0, 0.0, self.viewport.css.width, self.viewport.css.height);
        let mut clip = self
            .regions
            .document_clips
            .get(&document)
            .copied()
            .unwrap_or(ClipId(0));
        while clip != ClipId(0) {
            let node = &self.resolved.clips[clip.0 as usize];
            if let Some(shape) = &node.shape {
                let Some(next) = self.clip_window_rect(visible, node.space, shape) else {
                    return Some(Rect::default());
                };
                visible = next;
            }
            clip = node.parent;
        }
        if visible.size.width <= 0.0 || visible.size.height <= 0.0 {
            return Some(Rect::default());
        }
        project_inverse_bounds(visible, inverse)
    }

    fn clip_window_rect(
        &self,
        visible: Rect,
        space: crate::TransformId,
        shape: &ClipShape,
    ) -> Option<Rect> {
        let world = self.resolved.world[space.0 as usize];
        match shape {
            ClipShape::Rect(rect) => crate::project_bounds(*rect, world)
                .map_or(Some(visible), |bounds| visible.intersection(&bounds)),
            ClipShape::RoundedRect(rounded) => crate::project_bounds(rounded.rect, world)
                .map_or(Some(visible), |bounds| visible.intersection(&bounds)),
            ClipShape::Path(path, _) => {
                let b = path.bounding_box();
                let rect = Rect::new(
                    b.x0 as f32,
                    b.y0 as f32,
                    b.width() as f32,
                    b.height() as f32,
                );
                crate::project_bounds(rect, world)
                    .map_or(Some(visible), |bounds| visible.intersection(&bounds))
            }
            ClipShape::AxisAligned {
                rect,
                axes: [clip_x, clip_y],
            } => {
                if !clip_x && !clip_y {
                    return Some(visible);
                }
                if *clip_x && *clip_y {
                    return crate::project_bounds(*rect, world)
                        .map_or(Some(visible), |bounds| visible.intersection(&bounds));
                }
                let Some(inv) = self.resolved.inverse[space.0 as usize] else {
                    return Some(visible);
                };
                let Some(local) = project_inverse_bounds(visible, inv) else {
                    return Some(visible);
                };
                let x0 = if *clip_x {
                    local.origin.x.max(rect.origin.x)
                } else {
                    local.origin.x
                };
                let y0 = if *clip_y {
                    local.origin.y.max(rect.origin.y)
                } else {
                    local.origin.y
                };
                let x1 = if *clip_x {
                    local.max_x().min(rect.max_x())
                } else {
                    local.max_x()
                };
                let y1 = if *clip_y {
                    local.max_y().min(rect.max_y())
                } else {
                    local.max_y()
                };
                if x1 <= x0 || y1 <= y0 {
                    return None;
                }
                crate::project_bounds(Rect::new(x0, y0, x1 - x0, y1 - y0), world)
                    .map_or(Some(visible), |bounds| visible.intersection(&bounds))
            }
        }
    }

    pub fn scrollbar_at(&self, point: Point) -> Option<ScrollbarHit<'_>> {
        if !Rect::new(0., 0., self.viewport.css.width, self.viewport.css.height).contains(point) {
            return None;
        }
        let region = hit_region(&self.regions, &self.resolved, &self.scrolls, point)?;
        self.scrollbar_hit(region, point)
    }

    /// A captured drag retains the owner's local coordinate space outside
    /// the viewport and across resize. The latest presentation supplies the range.
    pub fn captured_scrollbar(
        &self,
        owner: DocumentNode,
        slot: usize,
        point: Point,
    ) -> Option<ScrollbarHit<'_>> {
        let region = self.regions.regions.iter().rev().find(|region| {
            region.pointer_events
                && region.scrollbar.as_ref().is_some_and(|s| {
                    self.scrolls[s.scroll.0 as usize].owner == owner && s.bar.slot() == slot
                })
        })?;
        self.scrollbar_hit(region, point)
    }

    fn scrollbar_hit(&self, region: &HitRegion, point: Point) -> Option<ScrollbarHit<'_>> {
        let s = region.scrollbar.as_ref()?;
        let node = &self.scrolls[s.scroll.0 as usize];
        let local = self.resolved.inverse[region.props.transform.0 as usize]?.project(point)?;
        let interaction = node.scrollbar_interaction[s.bar.slot()];
        let bounds = s.bar.presented_bounds(region.shape.rect, interaction);
        let geometry = s.bar.geometry(bounds, node, interaction);
        let part = if s.bar.axis.is_none() {
            Some(oxreact_types::fragment::ScrollbarPart::Corner)
        } else {
            geometry.as_ref()?.hit(local)
        };
        Some(ScrollbarHit {
            target: region.target,
            node,
            axis: s.bar.axis,
            part,
            local,
            geometry,
        })
    }
}

pub fn hit_test(snapshot: &HitSnapshot, css: Point) -> Option<Hit> {
    let Size { width, height } = snapshot.viewport.css;
    if !oxreact_types::Rect::new(0.0, 0.0, width, height).contains(css) {
        return None;
    }
    let region = hit_region(
        &snapshot.regions,
        &snapshot.resolved,
        &snapshot.scrolls,
        css,
    )?;
    Some(Hit {
        document: region.document,
        local: snapshot.document_point(region.document, css)?,
        target: region.target,
        cursor: region.cursor,
        listeners: region.listeners,
        scroll_chain: region.scroll_chain.clone(),
    })
}

pub fn hit_test_tree(
    tree: &HitTestTree,
    properties: &PropertyTrees,
    point: Point,
) -> Option<NodeId> {
    let resolved = ResolvedHitProperties::new(properties);
    hit_region(tree, &resolved, &properties.scrolls, point)
        .filter(|r| !r.scrollbar.as_ref().is_some_and(|s| s.viewport))
        .map(|region| region.target)
}

/// Every element with a hit region under the point, topmost first, each once.
/// `hit_test_tree` is the first of them. Like it, this leaves out elements
/// with `pointer-events: none`, as Chromium's `elementsFromPoint` does.
pub fn hit_test_tree_all(
    tree: &HitTestTree,
    properties: &PropertyTrees,
    point: Point,
) -> Vec<NodeId> {
    let resolved = ResolvedHitProperties::new(properties);
    let mut nodes: Vec<NodeId> = Vec::new();
    for region in tree.regions.iter().rev() {
        if !region.pointer_events
            || region.scrollbar.as_ref().is_some_and(|s| s.viewport)
            || !region_contains(region, &resolved, &properties.scrolls, point)
            || nodes.contains(&region.target)
        {
            continue;
        }
        nodes.push(region.target);
    }
    nodes
}

fn hit_region<'a>(
    tree: &'a HitTestTree,
    properties: &ResolvedHitProperties,
    scrolls: &[crate::ScrollNode],
    point: Point,
) -> Option<&'a HitRegion> {
    tree.regions
        .iter()
        .rev()
        .find(|region| region.pointer_events && region_contains(region, properties, scrolls, point))
}

fn region_contains(
    region: &HitRegion,
    properties: &ResolvedHitProperties,
    scrolls: &[crate::ScrollNode],
    point: Point,
) -> bool {
    properties.inverse[region.props.transform.0 as usize]
        .and_then(|inverse| inverse.project(point))
        .is_some_and(|local| match &region.scrollbar {
            Some(s) => {
                let state = scrolls[s.scroll.0 as usize].scrollbar_interaction[s.bar.slot()];
                (!s.bar.appearance.overlay || state.overlay_opacity > 0.)
                    && s.bar
                        .presented_bounds(region.shape.rect, state)
                        .contains(local)
            }
            None => rounded_contains(region.shape, local),
        })
        && properties.inside_clip(region.props.clip, point)
}

#[derive(Debug)]
pub struct ResolvedHitProperties {
    world: Box<[Matrix]>,
    inverse: Box<[Option<InversePlane>]>,
    clips: Arc<[crate::ClipNode]>,
}

impl ResolvedHitProperties {
    fn new(properties: &PropertyTrees) -> Self {
        let world = world_transforms(properties).into_boxed_slice();
        let inverse = world.iter().copied().map(InversePlane::new).collect();
        Self {
            world,
            inverse,
            clips: properties.clips.clone(),
        }
    }

    fn inside_clip(&self, mut clip: ClipId, point: Point) -> bool {
        while clip != ClipId(0) {
            let node = &self.clips[clip.0 as usize];
            if let Some(shape) = &node.shape
                && !self.inverse[node.space.0 as usize]
                    .and_then(|inverse| inverse.project(point))
                    .is_some_and(|local| clip_contains(shape, local))
            {
                return false;
            }
            clip = node.parent;
        }
        true
    }
}

pub fn world_transforms(properties: &PropertyTrees) -> Vec<Matrix> {
    let mut world = Vec::with_capacity(properties.transforms.len());
    for node in properties.transforms.iter() {
        let mut local = node.local;
        if let Some(sticky) = node.sticky {
            let scroll = &properties.scrolls[sticky.scroll.0 as usize];
            let offset = sticky_offset(sticky, scroll.scrollport, scroll.initial_offset);
            local = multiply(translation(offset.x, offset.y, 0.0), local);
        }
        if node.scroll != crate::ScrollId(0) {
            let offset = properties.scrolls[node.scroll.0 as usize].initial_offset;
            local = multiply(local, translation(-offset.x, -offset.y, 0.0));
        }
        if let Some(&parent) = world.get(node.parent.0 as usize) {
            local = multiply(parent, local);
        }
        world.push(local);
    }
    world
}

fn sticky_offset(sticky: StickyNode, port: Rect, scroll: Point) -> Point {
    let normal = sticky.normal_rect;
    let containing = sticky.containing_rect;
    let [top, right, bottom, left] = sticky.insets;
    Point {
        x: sticky_axis(
            [normal.origin.x, normal.max_x()],
            [containing.origin.x, containing.max_x()],
            [port.origin.x + scroll.x, port.max_x() + scroll.x],
            [left, right],
        ),
        y: sticky_axis(
            [normal.origin.y, normal.max_y()],
            [containing.origin.y, containing.max_y()],
            [port.origin.y + scroll.y, port.max_y() + scroll.y],
            [top, bottom],
        ),
    }
}

fn sticky_axis(
    [start, end]: [f32; 2],
    [containing_start, containing_end]: [f32; 2],
    [port_start, port_end]: [f32; 2],
    [start_inset, end_inset]: [Option<f32>; 2],
) -> f32 {
    let view_start = port_start + start_inset.unwrap_or_default();
    let mut shift = start_inset.map_or(0.0, |_| (view_start - start).max(0.0));
    if let Some(end_inset) = end_inset {
        let view_end = (port_end - end_inset).max(view_start + end - start);
        shift = shift.min(view_end - end);
    }
    shift.clamp(
        (containing_start - start).min(0.0),
        (containing_end - end).max(0.0),
    )
}

/// Projective inverse restricted to the painted z=0 plane. Inverting the
/// full 4x4 and inserting a screen-space z=0 would miss tilted planes.
#[derive(Clone, Copy, Debug)]
pub struct InversePlane(pub [[f64; 3]; 3]);

impl InversePlane {
    pub fn new(world: Matrix) -> Option<Self> {
        let [x, y, w] = [0, 1, 3].map(|i| [0, 1, 3].map(|j| f64::from(world[i][j])));
        let cross = |a: [f64; 3], b: [f64; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let adjugate = [cross(y, w), cross(w, x), cross(x, y)];
        let determinant: f64 = (0..3).map(|i| x[i] * adjugate[0][i]).sum();
        if determinant == 0.0 || !determinant.is_finite() {
            return None;
        }
        Some(Self(
            adjugate.map(|row| row.map(|value| value / determinant)),
        ))
    }

    pub fn project(self, point: Point) -> Option<Point> {
        let x = f64::from(point.x);
        let y = f64::from(point.y);
        let [u, v, w] = self.0.map(|row| row[0] * x + row[1] * y + row[2]);
        let local = Point {
            x: (u / w) as f32,
            y: (v / w) as f32,
        };
        (w > 0.0 && local.x.is_finite() && local.y.is_finite()).then_some(local)
    }
}

fn project_point(point: Point, matrix: Matrix) -> Option<Point> {
    let x = point.x;
    let y = point.y;
    let w = matrix[0][3] * x + matrix[1][3] * y + matrix[3][3];
    if w <= 0.0 {
        return None;
    }
    let out = Point {
        x: (matrix[0][0] * x + matrix[1][0] * y + matrix[3][0]) / w,
        y: (matrix[0][1] * x + matrix[1][1] * y + matrix[3][1]) / w,
    };
    (out.x.is_finite() && out.y.is_finite()).then_some(out)
}

fn project_inverse_bounds(rect: Rect, inverse: InversePlane) -> Option<Rect> {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for x in [rect.origin.x, rect.max_x()] {
        for y in [rect.origin.y, rect.max_y()] {
            let projected = inverse.project(Point { x, y })?;
            min[0] = min[0].min(projected.x);
            min[1] = min[1].min(projected.y);
            max[0] = max[0].max(projected.x);
            max[1] = max[1].max(projected.y);
        }
    }
    Some(Rect::new(min[0], min[1], max[0] - min[0], max[1] - min[1]))
}

fn clip_contains(shape: &ClipShape, point: Point) -> bool {
    match shape {
        ClipShape::Rect(rect) => rect.contains(point),
        ClipShape::RoundedRect(shape) => rounded_contains(*shape, point),
        ClipShape::Path(path, rule) => {
            let winding = path.winding(kurbo::Point::new(f64::from(point.x), f64::from(point.y)));
            match rule {
                FillRule::NonZero => winding != 0,
                FillRule::EvenOdd => winding.rem_euclid(2) == 1,
            }
        }
        ClipShape::AxisAligned {
            rect,
            axes: [clip_x, clip_y],
        } => {
            (!clip_x || (point.x >= rect.origin.x && point.x < rect.max_x()))
                && (!clip_y || (point.y >= rect.origin.y && point.y < rect.max_y()))
        }
    }
}

fn rounded_contains(shape: RoundedRect, point: Point) -> bool {
    let rect = shape.rect;
    if !rect.contains(point) {
        return false;
    }
    let corners = [
        (point.x - rect.origin.x, point.y - rect.origin.y),
        (rect.max_x() - point.x, point.y - rect.origin.y),
        (rect.max_x() - point.x, rect.max_y() - point.y),
        (point.x - rect.origin.x, rect.max_y() - point.y),
    ];
    corners
        .into_iter()
        .zip(shape.radii)
        .all(|((x, y), radius)| {
            x >= radius.width
                || y >= radius.height
                || (1.0 - x / radius.width).powi(2) + (1.0 - y / radius.height).powi(2) <= 1.0
        })
}

pub(crate) fn element_target(mirror: &dyn MirrorRead, mut id: NodeId) -> Option<NodeId> {
    while !id.is_none() {
        if mirror.is_element(id) {
            return Some(id);
        }
        id = mirror.parent(id)?;
    }
    None
}

pub(crate) fn listeners(mirror: &dyn MirrorRead, mut id: NodeId) -> ListenerFlags {
    let mut bits = mirror.listeners(NodeId::NONE).bits();
    while !id.is_none() {
        bits |= mirror.listeners(id).bits();
        id = mirror.parent(id).unwrap_or(NodeId::NONE);
    }
    ListenerFlags::from_bits(bits).expect("union of validated listener flags")
}
