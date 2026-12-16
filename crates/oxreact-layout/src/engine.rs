// SPDX-License-Identifier: MIT
//! The packed document thread entry point used by the composition binary.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

use oxreact_assets::Pack;
use oxreact_mirror::{Document, ScrollCommand};
use oxreact_style::{Cascade, screen};
use oxreact_types::{
    NodeId, Point, Rect,
    engine::{
        AnimationEvent, ColorScheme, DecodedBatch, DocumentEngine, EngineError, FaceId,
        FlushReport, FrameInput, IntersectionEmbedding, IntersectionEntry, IntersectionOptions,
        MeasureText, MediaState, ParsedDocument, ParsedNode, PointerMedia, Query, QueryValue,
        ResizeBox, ResizeDelivery, SelectMode, TextMetrics,
    },
    fragment::{FragmentId, FragmentTree, MirrorRead},
    journal::Opcode,
    render::{FrameDemand, ResourceSender, ResourceUpdate, Viewport},
};
use style::{
    device::servo::MediaData, queries::values::PrefersColorScheme,
    servo::media_features::PointerCapabilities,
};
use url::Url;

use crate::{
    ImageEvent, LayoutEngine,
    canvas::CanvasSubmit,
    font_loads::{FontCompletion, FontLoads, FontMutation},
    image_loads::ImageLoads,
    query::{self, Geometry},
    resources::Uploads,
};

/// The runtime keeps this engine on the document thread and commits the
/// snapshot through `FramePainter` after a successful frame update.
pub struct StaticDocument<'pack> {
    document: Document,
    cascade: Cascade<'pack>,
    layout: LayoutEngine,
    uploads: Uploads,
    image_loads: ImageLoads,
    font_loads: FontLoads,
    snapshot: FragmentTree,
    boxes: query::BoxIndex,
    layout_input: Option<(Viewport, MediaState)>,
    scroll: crate::scroll::ScrollState,
    changed: bool,
    /// Paint input changed outside the tree, such as window listeners.
    repaint: bool,
    fallback_base: Option<Url>,
    accessibility: Option<Box<crate::accessibility::Tracking>>,
    edited_textareas: BTreeSet<NodeId>,
    caret_edit_revision: u64,
    cascade_dirty: bool,
    reveal_caret: BTreeSet<NodeId>,
    editing_platform: crate::EditingPlatform,
    observers: crate::observers::Observers,
    time_origin: Option<Instant>,
    measure_timings: bool,
}

impl std::fmt::Debug for StaticDocument<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaticDocument")
            .field("document", &self.document.root())
            .field("fragments", &self.snapshot.nodes.len())
            .finish_non_exhaustive()
    }
}

impl<'pack> StaticDocument<'pack> {
    fn build_accessibility(
        &self,
        id: oxreact_types::DocumentId,
        ids: &mut oxreact_types::a11y::A11yNodeIds,
        cache: Option<&mut oxreact_a11y::ProjectionCache>,
    ) -> Result<oxreact_types::a11y::AccessibleDocument, EngineError> {
        let geometry = self.geometry();
        let mut tree = oxreact_a11y::build(
            &self.document,
            id,
            ids,
            self.fallback_base
                .as_ref()
                .unwrap_or(self.cascade.resources().document_url),
            cache,
            |node| {
                if let Some(&(table, rect)) = self.layout.table_parts.get(&node) {
                    geometry.client_rect(&self.snapshot.nodes[&table], rect)
                } else {
                    query::bounding(
                        geometry
                            .boxes(node)
                            .map(|f| geometry.client_rect(f, f.border_box)),
                    )
                }
            },
        )?;
        crate::accessibility::attach(&mut tree, id, ids, &geometry, &self.layout, false)?;
        Ok(tree)
    }

    pub fn css_warnings(&self) -> &[oxreact_style::CssWarning] {
        self.cascade.css_warnings()
    }

    pub fn css_supports(&self, condition: &[u16]) -> bool {
        self.cascade.css_supports(condition)
    }

    pub fn from_pack(
        pack: &'pack Pack,
        document_url: Url,
        resources: ResourceSender,
    ) -> Result<Self, EngineError> {
        let (document, _, cascade) = Cascade::from_pack(pack, document_url, screen(0., 0., 1.))
            .map_err(|error| EngineError::Resource(error.to_string()))?;
        Ok(Self::from_parts(document, cascade, pack, resources))
    }

    /// Allocate an independent document engine with an empty document root.
    /// Relative stylesheets, images and fonts resolve against its effective base.
    pub fn blank(
        pack: &'pack Pack,
        root: NodeId,
        quirks: oxreact_types::pack::QuirksMode,
        base: Url,
        resources: ResourceSender,
    ) -> Result<Self, EngineError> {
        let (document, cascade) = Cascade::empty(pack, base, screen(0., 0., 1.), root, quirks)
            .map_err(|error| EngineError::Resource(error.to_string()))?;
        Ok(Self::from_parts(document, cascade, pack, resources))
    }

    fn from_parts(
        document: Document,
        mut cascade: Cascade<'pack>,
        pack: &Pack,
        resources: ResourceSender,
    ) -> Self {
        let image_loads = ImageLoads::new(pack, cascade.resources().document_url);
        let font_loads = FontLoads::new(pack, cascade.resources().document_url);
        let measure_timings =
            std::env::var_os("OXREACT_ENGINE_TIMINGS").is_some_and(|value| value == "1");
        let layout = LayoutEngine {
            measure_timings,
            ..LayoutEngine::default()
        };
        cascade.set_font_metrics(&document, layout.fonts.metrics_source());
        Self {
            document,
            cascade,
            layout,
            uploads: Uploads::new(resources),
            image_loads,
            font_loads,
            boxes: query::BoxIndex::default(),
            layout_input: None,
            scroll: Default::default(),
            changed: true,
            repaint: false,
            fallback_base: None,
            accessibility: None,
            edited_textareas: BTreeSet::new(),
            caret_edit_revision: 0,
            cascade_dirty: true,
            reveal_caret: BTreeSet::new(),
            editing_platform: Default::default(),
            observers: Default::default(),
            time_origin: None,
            measure_timings,
            snapshot: FragmentTree {
                root: FragmentId(0),
                caret: None,
                ime_area: None,
                nodes: BTreeMap::new(),
                generation: 0,
            },
        }
    }

    pub fn with_blob_resolver(
        mut self,
        resolver: std::sync::Arc<oxreact_assets::BlobResolver>,
    ) -> Self {
        self.cascade.set_blob_resolver(resolver);
        self
    }

    /// Choose the desktop editing policy independently of the host running a fixture.
    pub fn with_editing_platform(mut self, platform: crate::EditingPlatform) -> Self {
        self.editing_platform = platform;
        self
    }

    /// Select the same scrollbar visibility as the host's rendering mode.
    pub fn with_visible_scrollbars(mut self, visible: bool) -> Self {
        self.layout.hide_scrollbars = !visible;
        self.changed = true;
        self
    }

    pub fn with_image_frame_demand(mut self, demand: FrameDemand) -> Self {
        self.font_loads.set_frame_demand(demand.clone());
        self.image_loads.set_frame_demand(demand);
        self
    }

    pub fn take_image_events(&mut self) -> Vec<ImageEvent> {
        self.image_loads.take_events(&self.document)
    }

    pub fn parse_color(&self, canvas: NodeId, text: &[u16]) -> Option<[u8; 4]> {
        self.cascade.canvas_color(&self.document, canvas, text)
    }

    pub fn validate_filter(&self, text: &[u16]) -> bool {
        self.cascade
            .canvas_filter(&self.document, None, text)
            .is_some()
            || self.cascade.canvas_filter_uses_url(&self.document, text)
    }

    pub fn canvas_filters(
        &self,
        canvas: Option<NodeId>,
        text: &[u16],
    ) -> Option<Box<[oxreact_types::fragment::Filter]>> {
        crate::canvas::parse_filter(&self.document, &self.cascade, canvas, text)
    }

    pub fn canvas_font_instance(
        &self,
        id: oxreact_types::render::FontInstanceId,
    ) -> Option<&oxreact_text::FontInstance> {
        self.layout.fonts.instance(id)
    }

    pub fn parse_canvas_font(&self, canvas: NodeId, text: &[u16]) -> Option<Vec<u16>> {
        self.cascade.canvas_font_css(&self.document, canvas, text)
    }

    pub fn take_font_completions(&mut self) -> Vec<FontCompletion> {
        self.collect_fonts();
        self.font_loads.drain()
    }

    fn collect_fonts(&mut self) {
        if self.font_loads.collect(self.cascade.resources()) {
            self.layout.document_fonts = self.font_loads.active_fonts();
            self.cascade_dirty = true;
            self.changed = true;
        }
    }

    fn resource_mutations<'a>(
        &self,
        batch: &DecodedBatch<'a>,
    ) -> Result<Vec<ResourceMutation<'a>>, EngineError> {
        let mut mutations = Vec::new();
        let mut buffers = BTreeSet::new();
        for (index, record) in batch.records.iter().enumerate() {
            let invalid = |reason: &str| EngineError::InvalidBatch {
                record: u32::try_from(index).ok(),
                reason: reason.into(),
            };
            let canvas = NodeId::from_raw(record.a);
            let mutation = match record.op {
                Opcode::CanvasSubmit => {
                    let bytes = batch
                        .staged_bytes
                        .iter()
                        .find(|(id, _)| *id == record.b)
                        .map(|(_, bytes)| *bytes)
                        .ok_or_else(|| invalid("missing canvas buffer"))?;
                    if bytes.len() != record.c as usize || !buffers.insert(record.b) {
                        return Err(invalid("invalid or duplicate canvas buffer"));
                    }
                    let submit = CanvasSubmit::parse(bytes).map_err(invalid)?;
                    ResourceMutation::CanvasSubmit(canvas, submit)
                }
                Opcode::CanvasSize => ResourceMutation::CanvasSize(canvas, [record.b, record.c]),
                Opcode::FontFace => ResourceMutation::Font(
                    FontMutation::parse(record, batch, &self.document, &self.cascade, &mut buffers)
                        .map_err(invalid)?,
                ),
                _ => continue,
            };
            mutations.push(mutation);
        }
        Ok(mutations)
    }

    fn publish_resources(
        &mut self,
        mutations: Vec<ResourceMutation<'_>>,
    ) -> Result<(), EngineError> {
        for mutation in mutations {
            match mutation {
                ResourceMutation::CanvasSize(id, size) => self.uploads.resize_canvas(id, size)?,
                ResourceMutation::CanvasSubmit(id, submit) => {
                    self.restyle_before_read()?;
                    self.collect_fonts();
                    self.layout.sync_fonts(&self.document, &self.cascade);
                    let rewritten = submit
                        .rewrite(
                            id,
                            &self.document,
                            &self.cascade,
                            &mut self.layout.fonts,
                            &self.layout.images,
                            &mut self.font_loads,
                        )
                        .map_err(|error| EngineError::Resource(error.into()))?;
                    self.uploads
                        .canvas_fonts(&self.layout.fonts, rewritten.fonts)?;
                    self.uploads
                        .canvas_images(self.layout.images_mut(), rewritten.images)?;
                    self.uploads.send(ResourceUpdate::SubmitCanvas {
                        id,
                        stream: rewritten.stream,
                    })?;
                }
                ResourceMutation::Font(mutation) => {
                    self.font_loads.apply(mutation);
                    self.layout.document_fonts = self.font_loads.active_fonts();
                    self.cascade_dirty = true;
                }
            }
        }
        Ok(())
    }

    fn start_image_sources(&mut self) {
        self.image_loads.start(
            &mut self.document,
            self.layout.images_mut(),
            self.cascade.resources(),
        );
    }
    fn geometry(&self) -> Geometry<'_> {
        Geometry {
            document: &self.document,
            tree: &self.snapshot,
            index: &self.boxes,
            margins: &self.layout.margins,
        }
    }

    /// A point in a box beside a child of other editability resolves before
    /// or after that child, by the half of it the point is nearer, as in
    /// Chromium; a press there never lands inside.
    fn beside_boundary(
        &self,
        hit: NodeId,
        node: NodeId,
        point: Point,
    ) -> Option<oxreact_types::engine::HitSelection> {
        use crate::text_flow::selectability::{beside_element, boundary_child};
        let child = boundary_child(&self.document, hit, node)?;
        let geometry = self.geometry();
        let rect = query::bounding(
            geometry
                .boxes(child)
                .map(|f| geometry.client_rect(f, f.border_box)),
        );
        let (x, y) = (point.x - rect.origin.x, point.y - rect.origin.y);
        if (0.0..rect.size.width).contains(&x) && (0.0..rect.size.height).contains(&y) {
            return None;
        }
        let (node, offset) = beside_element(&self.document, child, x >= rect.size.width / 2.0)?;
        let position = oxreact_types::engine::CaretPosition {
            node,
            offset,
            affinity: oxreact_types::engine::Affinity::Downstream,
        };
        Some(oxreact_types::engine::HitSelection {
            start: position,
            end: position,
        })
    }

    fn selection_at_hit(
        &mut self,
        hit: NodeId,
        point: Point,
        unit: oxreact_types::engine::PointerUnit,
        anchor: Option<(NodeId, u32)>,
    ) -> Option<oxreact_types::engine::HitSelection> {
        use oxreact_types::engine::{Affinity, CaretPosition, HitSelection, PointerUnit};
        self.layout.flows.prepare();
        let platform = self.editing_platform;
        let caret = self
            .layout
            .flows
            .caret_at(&self.geometry(), hit, point, platform)?;
        if let Some(position) = self.beside_boundary(hit, caret.0, point) {
            return Some(position);
        }
        let selected = self
            .layout
            .selection_unit(&self.document, hit, caret, anchor)?;
        let position = |(node, offset), affinity| CaretPosition {
            node,
            offset,
            affinity,
        };
        if selected.start != caret || selected.end != caret {
            return Some(HitSelection {
                start: position(selected.start, Affinity::Downstream),
                end: position(
                    selected.end,
                    if selected.end == selected.start {
                        Affinity::Downstream
                    } else {
                        Affinity::Upstream
                    },
                ),
            });
        }
        let mut distance = |affinity| {
            self.layout
                .flows
                .inline_caret(&self.document, caret, affinity)
                .map(|(id, rect)| {
                    crate::text_flow::distance(self.content_client_rect(id, rect), point)
                })
                .unwrap_or(f32::INFINITY)
        };
        let affinity = if distance(Affinity::Upstream) < distance(Affinity::Downstream) {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        let caret = position(caret, affinity);
        if unit == PointerUnit::Character {
            return Some(HitSelection {
                start: caret,
                end: caret,
            });
        }
        let geometry = Geometry {
            document: &self.document,
            tree: &self.snapshot,
            index: &self.boxes,
            margins: &self.layout.margins,
        };
        let host = crate::text_flow::selectability::editing_host(
            &self.document,
            anchor.map_or(caret.node, |p| p.0),
        );
        self.layout
            .flows
            .enclosing_unit(&geometry, caret, unit, host)
    }

    fn svg_bounds(&mut self, target: NodeId) -> Option<(Rect, Rect, NodeId)> {
        let root = std::iter::successors(Some(target), |id| self.document.parent(*id))
            .filter(|&id| self.document.is_svg_root(id))
            .last()?;
        let geometry = self.geometry();
        let border = geometry.boxes(root).next().map(|f| {
            crate::fragments::inset(crate::fragments::inset(f.border_box, f.border), f.padding)
        });
        let size = border.map_or(
            oxreact_types::Size {
                width: 300.0,
                height: 150.0,
            },
            |r| r.size,
        );
        let (local, viewport) =
            crate::svg::bounds(&self.document, &mut self.layout.fonts, root, target, size)?;
        let origin = border.map_or(Point::default(), |r| r.origin);
        let viewport = Rect {
            origin: Point {
                x: viewport.origin.x + origin.x,
                y: viewport.origin.y + origin.y,
            },
            ..viewport
        };
        Some((local, viewport, root))
    }

    fn update_edited_textareas(&mut self, input: &FrameInput<'_>) -> Result<bool, EngineError> {
        let start = self.measure_timings.then(Instant::now);
        let edits = self
            .edited_textareas
            .iter()
            .map(|owner| {
                let field = self.layout.editing.get(owner)?;
                self.snapshot.nodes.get(&field.fragment)?.scroll?;
                Some((*owner, field.fragment))
            })
            .collect::<Option<Vec<_>>>();
        let Some(edits) = edits else {
            return Ok(false);
        };
        let mut fragments = 0;
        for (owner, id) in edits {
            let (patch, field) =
                self.layout
                    .edit_textarea(&self.document, &self.cascade, &self.snapshot, id);
            self.uploads.prepare(
                patch.nodes.values(),
                &mut self.layout,
                self.cascade.resources(),
                input.tick.viewport.scale,
            )?;
            fragments += patch.nodes.len();
            let mut pending = vec![id];
            while let Some(id) = pending.pop() {
                if let Some(old) = self.snapshot.nodes.remove(&id) {
                    pending.extend(old.children);
                }
            }
            if self.document.focused() == Some(owner) {
                self.snapshot.caret = patch.caret;
                if let Some(caret) = &mut self.snapshot.caret {
                    caret.edit_revision = self.caret_edit_revision;
                }
            }
            self.snapshot.nodes.extend(patch.nodes);
            if let Some(field) = field {
                self.layout.editing.insert(owner, field);
            } else {
                self.layout.editing.remove(&owner);
            }
            self.scroll.publish(&mut self.snapshot, owner);
        }
        self.edited_textareas.clear();
        self.apply_scroll_commands(input, false);
        self.snapshot.generation = next_generation();
        self.repaint = false;
        if let Some(start) = start {
            eprintln!(
                "oxreact-engine frame={} style_us=0 layout_us={} fragments={} scope=textarea",
                input.tick.sequence,
                start.elapsed().as_micros(),
                fragments
            );
        }
        Ok(true)
    }

    fn resolve_viewport_units(&mut self) {
        let gutter = if self.layout.hide_scrollbars {
            oxreact_types::Size::default()
        } else {
            crate::scrollbars::viewport_unit_gutter(
                &self.document,
                &self.cascade,
                self.layout.scrollbar_theme,
            )
        };
        self.cascade
            .set_viewport_scrollbars(&mut self.document, gutter);
    }

    fn advance_animation_time(&mut self, input: &FrameInput<'_>) -> (Instant, bool) {
        let origin = *self.time_origin.get_or_insert(input.tick.vsync);
        let animated = self.document.set_animation_time(
            input
                .tick
                .vsync
                .saturating_duration_since(origin)
                .as_secs_f64(),
        );
        (origin, animated)
    }

    fn update_computed_style(&mut self, input: &FrameInput<'_>) -> Result<(), EngineError> {
        self.set_media_state(&input.tick.viewport, &input.media);
        self.collect_fonts();
        let (_, animated) = self.advance_animation_time(input);
        // Sampling consumes this tick. Keep layout pending for the next
        // geometry query or frame even if no more mutations arrive.
        self.changed |= animated;
        self.cascade_dirty |= animated;
        if self.cascade_dirty {
            self.restyle_before_read()?;
            self.restyle_for_font_metrics()?;
        }
        Ok(())
    }

    fn restyle_before_read(&mut self) -> Result<(), EngineError> {
        if self.cascade_dirty {
            self.cascade
                .restyle(&mut self.document)
                .map_err(|error| EngineError::Resource(error.to_string()))?;
            self.resolve_viewport_units();
            self.cascade_dirty = false;
        }
        Ok(())
    }

    /// Recomputes every style when the web fonts in effect change the
    /// primary fonts that font-relative units resolved against, as when a
    /// web font loads after the first frame.
    fn restyle_for_font_metrics(&mut self) -> Result<(), EngineError> {
        self.layout.sync_fonts(&self.document, &self.cascade);
        if self.layout.fonts.metrics_source().revalidate() {
            self.cascade.invalidate_font_metrics();
            self.cascade
                .restyle(&mut self.document)
                .map_err(|error| EngineError::Resource(error.to_string()))?;
        }
        Ok(())
    }

    fn field_client_rect(&self, field: &crate::editing::Field, rect: Rect) -> Rect {
        self.content_client_rect(field.fragment, rect)
    }

    /// Maps a rect in a box's unscrolled content to client coordinates.
    fn content_client_rect(&self, fragment: FragmentId, rect: Rect) -> Rect {
        let fragment = &self.snapshot.nodes[&fragment];
        let scroll = fragment
            .scroll
            .map_or(Point::default(), |frame| frame.offset);
        let rect = crate::editing::place(
            Point {
                x: -scroll.x,
                y: -scroll.y,
            },
            rect,
        );
        self.geometry().client_rect(fragment, rect)
    }

    fn ime_area(&self) -> Option<oxreact_types::fragment::ImeArea> {
        use oxreact_types::fragment::ImeArea;
        let Some(field) = self
            .document
            .focused()
            .and_then(|owner| self.layout.editing.get(&owner))
        else {
            let (fragment, rect) = self.layout.document_caret?;
            return Some(ImeArea::EditingHost(
                self.content_client_rect(fragment, rect),
            ));
        };
        let preedit = field.positions.preedit(&field.layout);
        Some(ImeArea::Field(if preedit.is_empty() {
            self.field_client_rect(field, field.active_caret())
        } else {
            query::bounding(preedit.into_iter().map(|(rect, _)| {
                self.field_client_rect(field, crate::editing::place(field.origin, rect))
            }))
        }))
    }

    fn reveal_document_caret(&mut self, host: NodeId, focus: (NodeId, u32)) -> bool {
        let Some((id, caret)) = self.layout.document_caret else {
            return false;
        };
        if self.document.focused() != Some(host)
            || !self
                .document
                .document_selection()
                .is_some_and(|s| s.host == Some(host) && s.focus == focus)
        {
            return false;
        }
        let mut current = Some(id);
        let mut changed = false;
        while let Some(ancestor_id) = current {
            let ancestor = &self.snapshot.nodes[&ancestor_id];
            current = ancestor.parent;
            if ancestor.style.stacking.position == oxreact_types::fragment::PositionKind::Fixed
                && ancestor.containing_block == Some(self.snapshot.root)
            {
                current = None;
            }
            let Some(scroll) = ancestor.scroll else {
                continue;
            };
            let source = &self.snapshot.nodes[&id];
            let own_scroll = source.scroll.map_or(Point::default(), |s| s.offset);
            let geometry = self.geometry();
            let Some(inverse) = geometry.client_plane(ancestor).inverse() else {
                continue;
            };
            let relative = geometry.client_plane(source).then(&inverse);
            let local = euclid::rect(
                caret.origin.x - own_scroll.x,
                caret.origin.y - own_scroll.y,
                caret.size.width,
                caret.size.height,
            );
            let Some(bounds) = relative.outer_transformed_rect(&local) else {
                continue;
            };
            let port = scroll.scrollport;
            let delta = |start: f32, end: f32, min: f32, max: f32| {
                if start < min {
                    start - min
                } else {
                    (end - max).max(0.)
                }
            };
            let offset = crate::scroll::clamp(
                scroll,
                Point {
                    x: scroll.offset.x
                        + delta(bounds.min_x(), bounds.max_x(), port.origin.x, port.max_x()),
                    y: scroll.offset.y
                        + delta(bounds.min_y(), bounds.max_y(), port.origin.y, port.max_y()),
                },
            );
            if offset != scroll.offset {
                self.scroll
                    .scroll_to(&mut self.snapshot, scroll.owner, offset);
                changed = true;
            }
        }
        changed
    }

    /// Applies scroll offsets, caret reveals and scroll commands to the
    /// tree, and tells whether any of them changed it.
    fn apply_scroll_commands(&mut self, input: &FrameInput<'_>, new_layout: bool) -> bool {
        if new_layout {
            self.scroll.reindex(&self.snapshot);
        }
        let mut changed = self
            .scroll
            .apply_compositor(&mut self.snapshot, input.scroll.offsets);
        if changed && let Some(cache) = &mut self.accessibility {
            cache.only_field_layout = false;
        }
        if new_layout {
            self.scroll.restore_offsets(&mut self.snapshot);
        }
        if let Some(node) = self.document.focused()
            && self.reveal_caret.contains(&node)
            && let Some(field) = self.layout.editing.get(&node)
            && let Some(fragment) = self.snapshot.nodes.get(&field.fragment)
            && let Some(scroll) = fragment.scroll
        {
            let caret = field.active_caret();
            let view = if self.document.html_element(node) == Some("textarea") {
                crate::fragments::inset(scroll.scrollport, fragment.padding)
            } else {
                scroll.scrollport
            };
            let reveal = |start, end, view_start, view_end, offset: f32| {
                if start < view_start + offset {
                    start - view_start
                } else if end > view_end + offset {
                    end - view_end
                } else {
                    offset
                }
            };
            let offset = Point {
                x: reveal(
                    caret.origin.x,
                    caret.max_x(),
                    view.origin.x,
                    view.max_x(),
                    scroll.offset.x,
                ),
                y: reveal(
                    caret.origin.y,
                    caret.max_y(),
                    view.origin.y,
                    view.max_y(),
                    scroll.offset.y,
                ),
            };
            self.scroll.scroll_to(&mut self.snapshot, node, offset);
            changed = true;
        }
        self.reveal_caret.clear();
        for command in self.document.take_scroll_commands() {
            if let Some(cache) = &mut self.accessibility {
                cache.only_field_layout = false;
            }
            changed = true;
            match command {
                ScrollCommand::To(mut owner, offset) => {
                    let element = self.document.html_element(owner);
                    if (element == Some("html")
                        && self.document.parent(owner) == Some(self.document.root()))
                        || (element == Some("body")
                            && self.document.quirks() == style::context::QuirksMode::Quirks)
                    {
                        owner = self.document.root();
                    }
                    self.scroll.scroll_to(&mut self.snapshot, owner, offset);
                }
                ScrollCommand::Focus(node) => {
                    for (owner, offset) in self.geometry().focus_scroll(node) {
                        self.scroll.scroll_to(&mut self.snapshot, owner, offset);
                    }
                }
            }
        }
        let ime_area = self.ime_area();
        changed |= ime_area != self.snapshot.ime_area;
        self.snapshot.ime_area = ime_area;
        if changed && let Some(cache) = &mut self.accessibility {
            cache.semantics.pending = true;
        }
        changed
    }
}

/// A fragment tree generation no other tree in the process has had.
fn next_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

enum ResourceMutation<'a> {
    CanvasSize(NodeId, [u32; 2]),
    CanvasSubmit(NodeId, CanvasSubmit<'a>),
    Font(FontMutation),
}

impl DocumentEngine for StaticDocument<'_> {
    fn flush(&mut self, batch: DecodedBatch<'_>) -> Result<FlushReport, EngineError> {
        let mutations = self.resource_mutations(&batch)?;
        let report =
            self.document
                .apply_decoded(batch)
                .map_err(|error| EngineError::InvalidBatch {
                    record: None,
                    reason: error.to_string(),
                })?;
        // A batch that only touched detached nodes, or reverted its own
        // writes, leaves style and layout as they were. Font faces change
        // the engine's fonts rather than the mirror.
        let rendered = self.document.batch_rendered();
        let focused = self.document.focused();
        let focused_host = focused.filter(|&node| {
            self.document
                .document_selection()
                .is_some_and(|s| s.host == Some(node))
        });
        let mut restart_blink = false;
        for record in batch.records {
            let owner = NodeId::from_raw(record.a);
            let edit = matches!(
                record.op,
                Opcode::SetValue | Opcode::SetSelection | Opcode::SetPreedit
            );
            restart_blink |= match record.op {
                // Multiple moves before a single frame can end where they began.
                Opcode::SetSelection | Opcode::Focus => focused == Some(owner),
                Opcode::DocumentSelection => focused_host.is_some(),
                Opcode::SetValue | Opcode::SetPreedit => rendered && focused == Some(owner),
                Opcode::SetText | Opcode::Insert | Opcode::Remove if rendered && !restart_blink => {
                    focused_host.is_some_and(|host| {
                        std::iter::successors(Some(owner), |&n| self.document.flat_parent(n))
                            .any(|n| n == host)
                    })
                }
                _ => false,
            };
            let textarea = edit && self.document.html_element(owner) == Some("textarea");
            if textarea {
                self.edited_textareas.insert(owner);
            } else if record.op == Opcode::Listeners && owner.is_none() {
                // Hit regions combine the window's listeners with the target's.
                self.repaint = true;
            } else if record.op == Opcode::FontFace {
                self.changed = true;
                self.cascade_dirty = true;
            } else if rendered && !matches!(record.op, Opcode::CanvasSubmit | Opcode::DefineAtom) {
                // A canvas's drawing reaches paint as a resource update, and
                // an atom only names later records. Neither changes style or
                // layout, so a page that redraws a canvas every frame does
                // not restyle and lay out every frame.
                self.changed |= record.op != Opcode::ScrollTo;
                self.cascade_dirty |= !matches!(
                    record.op,
                    Opcode::ScrollTo
                        | Opcode::SetSelection
                        | Opcode::SetPreedit
                        | Opcode::DocumentSelection
                );
            }
            if edit || record.op == Opcode::Focus {
                self.reveal_caret.insert(owner);
            }
        }
        if restart_blink {
            self.caret_edit_revision = self.caret_edit_revision.wrapping_add(1);
            if let Some(caret) = &mut self.snapshot.caret {
                caret.edit_revision = self.caret_edit_revision;
                self.repaint = true;
            }
        }
        self.start_image_sources();
        self.publish_resources(mutations)?;
        // A canvas can be drawn, sampled and released in one journal batch.
        for &owner in &report.released {
            self.uploads.release_canvas(owner)?;
            self.scroll.forget(owner);
            self.observers.forget(owner);
        }
        Ok(report)
    }

    fn update_layout(&mut self, input: &FrameInput<'_>) -> Result<(), EngineError> {
        self.start_image_sources();
        self.collect_fonts();
        self.changed |= self.image_loads.complete(self.layout.images_mut());
        let (origin, animated) = self.advance_animation_time(input);
        let viewport = input.tick.viewport;
        let layout_input = (viewport, input.media);
        if !animated && !self.changed && self.layout_input == Some(layout_input) {
            if self.edited_textareas.is_empty() {
                if self.apply_scroll_commands(input, false) | std::mem::take(&mut self.repaint) {
                    self.snapshot.generation = next_generation();
                }
                return Ok(());
            }
            if self.update_edited_textareas(input)? {
                return Ok(());
            }
        }
        let media = viewport_media(&viewport, &input.media);
        let style_start = self.measure_timings.then(Instant::now);
        if animated && !self.changed && self.layout_input == Some(layout_input) {
            self.cascade.sample_animations(&mut self.document);
        } else {
            self.cascade.set_preferences(&input.media);
            self.cascade
                .update(&mut self.document, media)
                .map_err(|error| EngineError::Resource(error.to_string()))?;
        }
        self.cascade_dirty = false;
        self.restyle_for_font_metrics()?;
        self.font_loads
            .start_used(&self.document, self.cascade.resources())?;
        self.layout.scrollbar_theme = input.media.scrollbars.theme;
        self.resolve_viewport_units();
        let layout_start = self.measure_timings.then(Instant::now);
        let mut snapshot = self
            .layout
            .layout(&self.document, &self.cascade, viewport.css);
        if let (Some(style_start), Some(layout_start)) = (style_start, layout_start) {
            eprintln!(
                "oxreact-engine frame={} style_us={} layout_us={} fragments={}",
                input.tick.sequence,
                (layout_start - style_start).as_micros(),
                layout_start.elapsed().as_micros(),
                snapshot.nodes.len()
            );
        }
        crate::motion::publish(&mut snapshot, &self.document, &self.cascade, origin);
        self.uploads.prepare(
            snapshot.nodes.values(),
            &mut self.layout,
            self.cascade.resources(),
            viewport.scale,
        )?;
        self.boxes = query::BoxIndex::build(&snapshot, &self.layout.anonymous);
        if let Some(caret) = &mut snapshot.caret {
            caret.edit_revision = self.caret_edit_revision;
        }
        if let Some(cache) = &mut self.accessibility {
            cache.semantics.pending = true;
            cache.only_field_layout = false;
        }
        self.snapshot = snapshot;
        self.layout_input = Some(layout_input);
        self.changed = false;
        self.edited_textareas.clear();
        self.apply_scroll_commands(input, true);
        self.snapshot.generation = next_generation();
        self.repaint = false;
        Ok(())
    }

    fn snapshot(&self) -> (&FragmentTree, &dyn MirrorRead) {
        (&self.snapshot, &self.document)
    }

    fn set_document_fallback_base(&mut self, url: &str) -> bool {
        let launch = self.cascade.resources().document_url;
        if self.fallback_base.as_ref().unwrap_or(launch).as_str() != url {
            self.fallback_base = Url::parse(url).ok().filter(|base| base != launch);
            let active = self.accessibility.is_some();
            self.clear_accessibility_cache();
            return active;
        }
        false
    }

    fn accessibility_document(
        &self,
        id: oxreact_types::DocumentId,
        ids: &mut oxreact_types::a11y::A11yNodeIds,
    ) -> Result<oxreact_types::a11y::AccessibleDocument, EngineError> {
        let mut tree = self.build_accessibility(id, ids, None)?;
        tree.nodes.sort_unstable_by_key(|p| p.0);
        Ok(tree)
    }

    fn clear_accessibility_cache(&mut self) {
        self.document.set_accessibility_tracking(false);
        self.accessibility = None;
    }
    fn accessibility_dirty(&self) -> bool {
        self.accessibility
            .as_ref()
            .is_none_or(|c| c.semantics.pending)
            || self
                .document
                .accessibility_changes()
                .is_some_and(|c| c.pending)
    }
    fn project_accessibility(
        &mut self,
        id: oxreact_types::DocumentId,
        ids: &mut oxreact_types::a11y::A11yNodeIds,
    ) -> Result<oxreact_types::a11y::AccessibleDocument, EngineError> {
        self.document.set_accessibility_tracking(true);
        let mut cache = self.accessibility.take().unwrap_or_default();
        cache.semantics.measure_timings = self.measure_timings;
        let changes = self
            .document
            .take_accessibility_changes()
            .unwrap_or_default();
        cache.semantics.apply_changes(changes);
        let mut tree = self.build_accessibility(id, ids, Some(&mut cache.semantics))?;
        tree.nodes.sort_unstable_by_key(|p| p.0);
        cache.fields.clear();
        for (ax_id, node) in &tree.nodes {
            if let Some(oxreact_types::a11y::A11yNode::Dom(owner)) =
                ids.resolve(oxreact_types::a11y::accesskit::TreeId::ROOT, *ax_id)
                && self.document.html_element(owner.node) == Some("textarea")
                && self.layout.editing.contains_key(&owner.node)
            {
                cache.fields.insert(owner.node, (*ax_id, node.clone()));
            }
        }
        cache.only_field_layout = true;
        self.accessibility = Some(cache);
        Ok(tree)
    }

    fn accessibility_field_patch(
        &mut self,
        id: oxreact_types::DocumentId,
        ids: &mut oxreact_types::a11y::A11yNodeIds,
    ) -> Result<Option<oxreact_types::a11y::A11yFieldPatch>, EngineError> {
        let Some(cache) = &self.accessibility else {
            return Ok(None);
        };
        let Some(changes) = self.document.accessibility_changes() else {
            return Ok(None);
        };
        if !cache.only_field_layout
            || changes.outside_text_edit
            || changes.nodes.is_empty()
            || !changes.nodes.iter().all(|&node| {
                cache.fields.contains_key(&node)
                    && self.layout.editing.contains_key(&node)
                    && cache.semantics.independent_field(&self.document, node)
            })
        {
            return Ok(None);
        }
        let mut cache = self.accessibility.take().unwrap();
        let changes = self.document.take_accessibility_changes().unwrap();
        let patch = crate::accessibility::patch_fields(
            &mut cache.fields,
            &changes.nodes,
            id,
            ids,
            &self.geometry(),
            &self.layout,
        )?;
        cache.semantics.apply_changes(changes);
        cache.semantics.invalidate(&self.document);
        self.accessibility = Some(cache);
        Ok(Some(patch))
    }

    fn embedded_viewport(&self, owner: NodeId) -> Option<Rect> {
        self.geometry()
            .boxes(owner)
            .find_map(|f| f.embedded_viewport())
    }

    fn resize_entries(&mut self, deeper_than: u32) -> ResizeDelivery {
        let geometry = Geometry {
            document: &self.document,
            tree: &self.snapshot,
            index: &self.boxes,
            margins: &self.layout.margins,
        };
        let scale = self
            .layout_input
            .map_or(1.0, |(viewport, _)| viewport.scale);
        self.observers.resize_entries(&geometry, scale, deeper_than)
    }

    fn intersection_embedding(&self, owner: NodeId) -> Option<IntersectionEmbedding> {
        Some(crate::observers::embedding(&self.geometry(), owner))
    }
    fn observes_outer_viewport(&self) -> bool {
        self.observers
            .intersection
            .iter()
            .any(|obs| obs.options.root.is_none())
    }
    fn intersection_entries(&mut self, now: Instant) -> Vec<IntersectionEntry> {
        self.embedded_intersections(self.time_origin.unwrap_or(now), now, &[])
    }
    fn embedded_intersections(
        &mut self,
        time_origin: Instant,
        now: Instant,
        ancestors: &[IntersectionEmbedding],
    ) -> Vec<IntersectionEntry> {
        let geometry = Geometry {
            document: &self.document,
            tree: &self.snapshot,
            index: &self.boxes,
            margins: &self.layout.margins,
        };
        self.observers
            .intersection_entries(&geometry, time_origin, now, ancestors)
    }

    fn observe_resize(&mut self, observer: u32, target: NodeId, kind: ResizeBox) {
        self.observers.observe_resize(observer, target, kind);
    }

    fn unobserve_resize(&mut self, observer: u32, target: NodeId) {
        self.observers
            .resize
            .retain(|r| r.observer != observer || r.target != target);
    }

    fn disconnect_resize(&mut self, observer: u32) {
        self.observers.resize.retain(|r| r.observer != observer);
    }

    fn observe_intersection(
        &mut self,
        observer: u32,
        target: NodeId,
        options: IntersectionOptions,
    ) {
        self.observers
            .observe_intersection(observer, target, options);
    }

    fn unobserve_intersection(&mut self, observer: u32, target: NodeId) {
        self.observers
            .intersection
            .retain(|r| r.observer != observer || r.target != target);
    }

    fn disconnect_intersection(&mut self, observer: u32) {
        self.observers
            .intersection
            .retain(|r| r.observer != observer);
    }

    fn query(
        &mut self,
        input: &FrameInput<'_>,
        query: Query<'_>,
    ) -> Result<QueryValue, EngineError> {
        let node = match query {
            Query::BoundingRect(id)
            | Query::ClientRects(id)
            | Query::Scrollport(id)
            | Query::BoxMetrics(id)
            | Query::SvgBBox(id)
            | Query::SvgComputedTextLength(id)
            | Query::FocusScroll(id)
            | Query::CaretRect(id, _)
            | Query::OffsetFromPoint(id, _) => id,
            Query::ComputedStyle { node, .. } | Query::TextRects { node, .. } => node,
            Query::Selector { scope, .. } => scope,
            Query::SelectionText { anchor, .. } => anchor.0,
            Query::CaretMove(_) => self.document.root(),
            Query::RevealCaret { host, .. } => host,
            Query::CaretAtHit { hit, .. } | Query::SelectionAtHit { hit, .. } => hit,
            // The document-thread bridge owns FramePainter, and handles these
            // queries against the fresh snapshot without reversing the
            // engine-to-paint seam. It asks for CaretAtHit with the hit element.
            Query::ElementFromPoint(_) | Query::ElementsFromPoint(_) | Query::CaretFromPoint(_) => {
                return Err(EngineError::Unsupported("hit test without a frame painter"));
            }
            Query::SheetRules(id) | Query::SheetLoaded(id) => id,
        };
        if !self.document.contains(node) {
            return Err(EngineError::MissingNode(node));
        }
        if let Query::SheetRules(id) = query {
            self.restyle_before_read()?;
            return Ok(QueryValue::Strings(
                self.cascade.sheet_rules(&self.document, id),
            ));
        }
        if let Query::SheetLoaded(id) = query {
            self.restyle_before_read()?;
            return Ok(QueryValue::Bool(self.cascade.has_sheet(id)));
        }
        if let Query::Selector { selector, mode, .. } = query {
            self.restyle_before_read()?;
            // A batch that only changed detached elements skips the restyle
            // that would cache their ids and classes.
            self.document.refresh_selectors();
            return self.document.select(
                node,
                selector,
                mode,
                &self.cascade.resources().document_url.clone().into(),
            );
        }
        let style_only = matches!(query, Query::ComputedStyle { property, .. }
            if !query::needs_used_value(property));
        if style_only {
            self.update_computed_style(input)?;
        } else {
            self.update_layout(input)?;
        }
        Ok(match query {
            Query::BoundingRect(_) | Query::ClientRects(_) => {
                let svg = (self.geometry().boxes(node).next().is_none()
                    && crate::svg::element_name(&self.document, node).is_some())
                .then(|| self.svg_bounds(node))
                .flatten();
                let geometry = self.geometry();
                let rects: Vec<_> = if let Some((_, rect, root)) = svg {
                    geometry
                        .boxes(root)
                        .next()
                        .map(|f| geometry.client_rect(f, rect))
                        .into_iter()
                        .collect()
                } else if let Some(&(table, rect)) = self.layout.table_parts.get(&node) {
                    vec![geometry.client_rect(&self.snapshot.nodes[&table], rect)]
                } else {
                    geometry
                        .boxes(node)
                        .map(|f| geometry.client_rect(f, f.border_box))
                        .collect()
                };
                match query {
                    Query::BoundingRect(_) => QueryValue::Rect(query::bounding(rects.into_iter())),
                    _ => QueryValue::Rects(rects),
                }
            }
            Query::Scrollport(_) => {
                let geometry = self.geometry();
                let fragment = if node == self.document.root() {
                    Some(geometry.viewport())
                } else {
                    geometry.boxes(node).next()
                };
                fragment
                    .and_then(|f| {
                        f.scroll
                            .filter(|s| s.scroll_x || s.scroll_y)
                            .map(|s| geometry.client_rect(f, s.scrollport))
                    })
                    .map_or(QueryValue::Void, QueryValue::Rect)
            }
            Query::BoxMetrics(_) => QueryValue::BoxMetrics(self.geometry().box_metrics(node)),
            Query::ComputedStyle {
                pseudo, property, ..
            } => QueryValue::String(query::computed_style(
                &self.document,
                &self.cascade,
                (!style_only).then(|| self.geometry()).as_ref(),
                node,
                pseudo,
                property,
            )),
            Query::SvgBBox(_) => QueryValue::Rect(
                self.svg_bounds(node)
                    .map_or(Rect::default(), |(local, _, _)| local),
            ),
            Query::SvgComputedTextLength(_) => QueryValue::Number(
                crate::svg_text::measure(&mut self.layout.fonts, &self.document, node).length,
            ),
            Query::FocusScroll(_) => QueryValue::Void,
            Query::RevealCaret { host, focus } => {
                let changed = self.reveal_document_caret(host, focus);
                if changed {
                    if let Some(cache) = &mut self.accessibility {
                        cache.semantics.pending = true;
                        cache.only_field_layout = false;
                    }
                    self.snapshot.ime_area = self.ime_area();
                    self.snapshot.generation = next_generation();
                }
                QueryValue::Bool(changed)
            }
            Query::CaretMove(request) => {
                let geometry = Geometry {
                    document: &self.document,
                    tree: &self.snapshot,
                    index: &self.boxes,
                    margins: &self.layout.margins,
                };
                QueryValue::CaretMove(self.layout.flows.move_caret(
                    &geometry,
                    self.editing_platform,
                    request,
                ))
            }
            Query::SelectionText { anchor, focus } => {
                QueryValue::String(self.layout.selection_text(&self.document, anchor, focus))
            }
            Query::CaretRect(_, offset) => {
                let rect = if let Some(field) = self.layout.editing.get(&node) {
                    self.field_client_rect(field, field.caret(offset))
                } else if self
                    .document
                    .document_selection()
                    .is_some_and(|sel| sel.focus == (node, offset))
                    && let Some((fragment, rect)) = self.layout.document_caret
                {
                    self.content_client_rect(fragment, rect)
                } else {
                    let (fragment, rect) = self
                        .layout
                        .inline_caret(&self.document, (node, offset), crate::Affinity::Downstream)
                        .ok_or(EngineError::Unsupported("caret geometry for this node"))?;
                    self.content_client_rect(fragment, rect)
                };
                QueryValue::Rect(rect)
            }
            Query::OffsetFromPoint(_, point) => {
                let field = self
                    .layout
                    .editing
                    .get(&node)
                    .ok_or(EngineError::Unsupported("text position for this node"))?;
                let fragment = &self.snapshot.nodes[&field.fragment];
                let point = self
                    .geometry()
                    .document_point(fragment, point)
                    .ok_or(EngineError::Unsupported("non-invertible text geometry"))?;
                let scroll = fragment
                    .scroll
                    .map_or(Point::default(), |frame| frame.offset);
                QueryValue::Number(f64::from(field.offset_at(Point {
                    x: point.x + scroll.x,
                    y: point.y + scroll.y,
                })))
            }
            Query::TextRects {
                start_utf16,
                end_utf16,
                ..
            } => {
                self.layout.flows.prepare();
                let rects = if self.document.is_text(node) {
                    self.layout.flows.text_rects(node, start_utf16, end_utf16)
                } else {
                    Vec::new()
                };
                QueryValue::Rects(
                    rects
                        .into_iter()
                        .map(|(fragment, rect)| self.content_client_rect(fragment, rect))
                        .collect(),
                )
            }
            Query::SelectionAtHit {
                point,
                unit,
                anchor,
                ..
            } => QueryValue::HitSelection(self.selection_at_hit(node, point, unit, anchor)),
            Query::CaretAtHit { point, .. } => {
                self.layout.flows.prepare();
                QueryValue::Caret(self.layout.flows.caret_at(
                    &self.geometry(),
                    node,
                    point,
                    self.editing_platform,
                ))
            }
            Query::ElementFromPoint(_)
            | Query::ElementsFromPoint(_)
            | Query::CaretFromPoint(_)
            | Query::Selector { .. }
            | Query::SheetRules(_)
            | Query::SheetLoaded(_) => {
                unreachable!()
            }
        })
    }

    fn css_supports(&self, condition: &[u16]) -> bool {
        StaticDocument::css_supports(self, condition)
    }

    fn take_image_events(&mut self) -> Vec<ImageEvent> {
        StaticDocument::take_image_events(self)
    }

    fn specified_value(&self, name: &str, value: &str) -> Option<String> {
        self.cascade.specified_value(&self.document, name, value)
    }

    fn parse_rule(&self, text: &[u16]) -> Option<Vec<u16>> {
        self.cascade.parse_rule(&self.document, text)
    }

    fn has_running_animations(&self) -> bool {
        self.document.has_running_animations()
    }

    fn take_animation_events(&mut self) -> Vec<AnimationEvent> {
        self.document.take_animation_events()
    }

    fn set_media_state(&mut self, viewport: &Viewport, media: &MediaState) {
        let device_changed = self
            .cascade
            .set_media(&self.document, viewport_media(viewport, media));
        let preferences_changed = self.cascade.set_preferences(media);
        let theme_changed = self.layout.scrollbar_theme != media.scrollbars.theme;
        self.layout.scrollbar_theme = media.scrollbars.theme;
        if device_changed || preferences_changed || theme_changed {
            self.changed = true;
            self.cascade_dirty = true;
        }
    }

    fn evaluate_media(&self, query: &[u16]) -> (Vec<u16>, bool) {
        self.cascade.evaluate_media(query)
    }

    fn parse_fragment(
        &self,
        context: NodeId,
        html: &[u16],
    ) -> Result<Vec<ParsedNode>, EngineError> {
        crate::html_fragment::parse(&self.document, context, html, self.measure_timings)
    }

    fn parse_html_document(&self, html: &[u16]) -> Result<ParsedDocument, EngineError> {
        crate::html_fragment::parse_document(html, self.measure_timings)
    }

    fn select_detached(
        &self,
        root: NodeId,
        quirks: oxreact_types::pack::QuirksMode,
        is_html: bool,
        batches: &[DecodedBatch<'_>],
        scope: NodeId,
        selector: &str,
        mode: SelectMode,
    ) -> Result<QueryValue, EngineError> {
        let quirks = match quirks {
            oxreact_types::pack::QuirksMode::Standards => style::context::QuirksMode::NoQuirks,
            oxreact_types::pack::QuirksMode::LimitedQuirks => {
                style::context::QuirksMode::LimitedQuirks
            }
            oxreact_types::pack::QuirksMode::Quirks => style::context::QuirksMode::Quirks,
        };
        let to_engine_error = |error: oxreact_mirror::ReplayError| EngineError::InvalidBatch {
            record: None,
            reason: error.to_string(),
        };
        let mut document =
            Document::new_with_mode(root, quirks, is_html).map_err(to_engine_error)?;
        for &batch in batches {
            document.apply_decoded(batch).map_err(to_engine_error)?;
        }
        document.refresh_selectors();
        document.select(
            scope,
            selector,
            mode,
            &self.cascade.resources().document_url.clone().into(),
        )
    }

    fn measure_text(&mut self, request: MeasureText<'_>) -> Result<TextMetrics, EngineError> {
        self.restyle_before_read()?;
        self.collect_fonts();
        self.layout.sync_fonts(&self.document, &self.cascade);
        let font = self
            .cascade
            .canvas_font(&self.document, request.font_environment, request.font_css)
            .or_else(|| {
                self.cascade.canvas_font(
                    &self.document,
                    request.font_environment,
                    "10px sans-serif",
                )
            })
            .expect("default Canvas font parses");
        self.font_loads
            .start_matching(&font, request.text, self.cascade.resources())?;
        Ok(self.layout.fonts.measure_canvas(request, &font))
    }

    fn parse_color(&self, canvas: NodeId, text: &[u16]) -> Option<[u8; 4]> {
        StaticDocument::parse_color(self, canvas, text)
    }

    fn parse_canvas_font(&self, canvas: NodeId, css: &[u16]) -> Option<Vec<u16>> {
        StaticDocument::parse_canvas_font(self, canvas, css)
    }

    fn validate_filter(&self, text: &[u16]) -> bool {
        StaticDocument::validate_filter(self, text)
    }

    fn font_load(&mut self, face: FaceId) -> Result<(), EngineError> {
        self.font_loads.start(face, self.cascade.resources())
    }

    fn take_font_load_starts(&mut self) -> Vec<FaceId> {
        self.font_loads.drain_starts()
    }

    fn take_font_completions(&mut self) -> Vec<FontCompletion> {
        StaticDocument::take_font_completions(self)
    }

    fn match_font_faces(&self, font: &[u16], text: &[u16]) -> Result<Vec<FaceId>, EngineError> {
        let font = String::from_utf16_lossy(font);
        let font = self
            .cascade
            .canvas_font(&self.document, None, &font)
            .ok_or_else(|| EngineError::Resource("invalid CSS font shorthand".into()))?;
        Ok(self.font_loads.matches(&font, text))
    }

    fn drag_image_fallback(
        &mut self,
        target: oxreact_types::DocumentNode,
    ) -> Option<oxreact_types::render::DragImageFallback> {
        use oxreact_assets::ElementImage;
        use oxreact_types::{Size, render::DragImageFallback};

        if target.document != self.uploads.document() {
            return None;
        }
        let node = target.node;
        if let Some([width, height]) = self.document.canvas_bitmap_size(node) {
            return (width > 0 && height > 0).then_some(DragImageFallback::Canvas {
                id: target,
                size: Size {
                    width: width as f32,
                    height: height as f32,
                },
            });
        }
        let src = self.document.image_src(node)?;
        if src.trim().is_empty() {
            return None;
        }
        let url = self.cascade.resources().resolve(src)?;
        let ElementImage::Finished(Some([width, height])) =
            self.layout.images().element_state(&url)?
        else {
            return None;
        };
        if width == 0 || height == 0 {
            return None;
        }
        let key = self.layout.images().decoded_element_key(&url)?;
        self.uploads
            .canvas_images(self.layout.images_mut(), vec![key])
            .ok()?;
        Some(DragImageFallback::Image {
            document: target.document,
            key,
            size: Size {
                width: width as f32,
                height: height as f32,
            },
        })
    }
}

fn viewport_media(viewport: &Viewport, state: &MediaState) -> MediaData {
    let mut media = screen(
        viewport.css.width,
        viewport.css.height,
        viewport.scale as f32,
    );
    media.prefers_color_scheme = match state.color_scheme {
        ColorScheme::Light => PrefersColorScheme::Light,
        ColorScheme::Dark => PrefersColorScheme::Dark,
    };
    media.primary_pointer_capabilities = match state.primary_pointer {
        PointerMedia::None => PointerCapabilities::empty(),
        PointerMedia::Coarse => PointerCapabilities::COARSE,
        PointerMedia::Fine => PointerCapabilities::FINE,
    };
    media
        .primary_pointer_capabilities
        .set(PointerCapabilities::HOVER, state.primary_hover);
    media.all_pointer_capabilities = media.primary_pointer_capabilities;
    if state.any_coarse_pointer {
        media
            .all_pointer_capabilities
            .insert(PointerCapabilities::COARSE);
    }
    if state.any_fine_pointer {
        media
            .all_pointer_capabilities
            .insert(PointerCapabilities::FINE);
    }
    if state.any_hover {
        media
            .all_pointer_capabilities
            .insert(PointerCapabilities::HOVER);
    }
    media
}
