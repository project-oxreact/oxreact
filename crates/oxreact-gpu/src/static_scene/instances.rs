// SPDX-License-Identifier: MIT

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use bytemuck::{Pod, Zeroable};
use oxreact_paint::{
    BorderStyle, ClipId, ClipShape, CommittedFrame, EffectId, GradientGeometry, ImageSource,
    InversePlane, Matrix, Primitive, PropertyRefs, RoundedRect, SamplingMode, ScrollbarArrow,
    ScrollbarMark, resolve_gradient,
};
use oxreact_types::{
    Point, Rect, Size,
    fragment::{BackgroundImage, FragmentId},
    render::{BitmapFormat, ResourceKey},
};

use super::{
    background::{Tile, tile},
    color::{RAMP_WIDTH, bevel, gradient_ramp, srgb},
    depth,
    paths::Paths,
    resources::{Resources, texture},
};
use crate::{Error, SCENE_FORMAT, extent};

/// Reads the first gradient ramp texel at or past a pixel instead of blending
/// two. A CSS gradient's ramp samples the gradient per texel, so this matches
/// Chromium's per-pixel evaluation at hard stops; a ramp resource with a few
/// texels to interpolate keeps the linear blend.
const UNBLENDED_RAMP: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct Instance {
    bounds: [f32; 4],
    shape: [f32; 4],
    radii: [[f32; 4]; 2],
    inner: [f32; 4],
    inner_radii: [[f32; 4]; 2],
    colors: [[f32; 4]; 4],
    params: [f32; 4],
    extra: [f32; 4],
    texels: [f32; 4],
    sample_rect: [f32; 4],
    tile: [f32; 4],
    period: [f32; 4],
    flags: [u32; 4],
    clip_stop: [u32; 4],
}

impl Instance {
    fn new(bounds: Rect, props: PropertyRefs, kind: u32) -> Self {
        Self {
            bounds: rect(bounds),
            flags: [props.transform.0, props.clip.0, kind, 0],
            ..Self::zeroed()
        }
    }

    fn shape(&mut self, shape: RoundedRect) {
        self.shape = rect(shape.rect);
        self.radii = radii(shape);
    }

    fn tile(&mut self, tile: Tile) {
        self.tile = rect(tile.rect);
        self.period[..2].copy_from_slice(&tile.period);
        self.period[2] = 1.0;
    }

    /// `flags.w`: geometry kind in bits 0-1, repeating in bit 2, and
    /// [`UNBLENDED_RAMP`] in bit 3.
    fn gradient(
        &mut self,
        shape: RoundedRect,
        geometry: GradientGeometry,
        range: [f32; 2],
        repeating: bool,
    ) {
        self.flags[2] = 3;
        self.shape(shape);
        let (kind, params) = gradient_geometry(geometry);
        self.flags[3] = kind | ((repeating as u32) << 2);
        self.params = params;
        self.extra[..2].copy_from_slice(&range);
    }

    /// A scrollbar arrow: `params` holds two corners of its triangle, and
    /// `extra` the third and the corner radius.
    fn arrow(&mut self, button: Rect, arrow: ScrollbarArrow, color: [f32; 4]) {
        self.flags[2] = 7;
        self.shape(RoundedRect::new(button, Default::default()));
        let [a, b, c] = arrow.corners;
        self.params = [a.x, a.y, b.x, b.y];
        self.extra = [c.x, c.y, arrow.radius, 0.0];
        self.colors[0] = color;
    }

    /// The colours of the inner halves of groove and ridge sides. Borders
    /// sample no image, so they use the sampling fields.
    fn inner_half_colors(&mut self, [top, right, bottom, left]: [[f32; 4]; 4]) {
        self.texels = top;
        self.sample_rect = right;
        self.tile = bottom;
        self.period = left;
    }

    fn inner(&mut self, shape: RoundedRect) {
        self.inner = rect(shape.rect);
        self.inner_radii = radii(shape);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct RasterTransform {
    forward: Matrix,
    inverse: [[f32; 4]; 3],
}

impl RasterTransform {
    pub fn new(forward: Matrix) -> Self {
        Self {
            forward,
            inverse: inverse_plane(forward).unwrap_or_default(),
        }
    }
}

fn inverse_plane(world: Matrix) -> Option<[[f32; 4]; 3]> {
    let InversePlane(inverse) = InversePlane::new(world)?;
    Some(inverse.map(|[a, b, c]| [a as f32, b as f32, c as f32, 0.0]))
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct Clip {
    inverse: [[f32; 4]; 3],
    shape: [f32; 4],
    radii: [[f32; 4]; 2],
    texels: [f32; 4],
    flags: [u32; 4],
}

#[derive(Debug)]
pub(super) struct Batch {
    pub indices: Range<u32>,
    pub effect: EffectId,
    pub texture: usize,
    pub scissor: [u32; 4],
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Masks {
    pub composite: Option<u32>,
    pub backdrop: Option<u32>,
}

#[derive(Debug)]
pub(super) struct Prepared {
    pub instances: Vec<Instance>,
    pub batches: Vec<Batch>,
    pub textures: Vec<wgpu::TextureView>,
    pub matrices: Vec<Matrix>,
    pub clips: Vec<Clip>,
    pub masks: Vec<Masks>,
}

fn border_instance(
    mut draw: Instance,
    shape: RoundedRect,
    sides: [oxreact_paint::BorderSide; 4],
    world: Matrix,
    scale: f32,
) -> Option<Instance> {
    draw.flags[2] = 1;
    let mut outer = shape;
    draw.params = sides.map(|side| side.width.max(0.0));
    let mut inner = shape.inset(draw.params);
    if pixel_aligned(world, scale) {
        let snapped = snap_rect(outer.rect, scale);
        if snapped.size.width <= 0.0 || snapped.size.height <= 0.0 {
            return None;
        }
        // The curved corners keep analytic coverage. Snap the
        // straight outer and inner edges in the same paint space.
        outer = RoundedRect::new(snapped, outer.radii);
        inner = RoundedRect::new(snap_rect(inner.rect, scale), inner.radii);
        draw.params = [
            inner.rect.origin.y - outer.rect.origin.y,
            outer.rect.max_x() - inner.rect.max_x(),
            outer.rect.max_y() - inner.rect.max_y(),
            inner.rect.origin.x - outer.rect.origin.x,
        ];
        draw.bounds = rect(inflate(outer.rect, 1.0 / scale));
    }
    draw.shape(outer);
    draw.inner(inner);
    draw.extra = sides.map(|side| border_style(side.style) as f32);
    let colors: [_; 4] = std::array::from_fn(|index| side_colors(sides[index], index));
    draw.colors = colors.map(|[outer, _]| outer);
    draw.inner_half_colors(colors.map(|[_, inner]| inner));
    Some(draw)
}

impl Prepared {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        resources: &Resources,
        frame: &CommittedFrame,
        (paths, matrices): (&Paths, Vec<Matrix>),
        placeholder: &wgpu::TextureView,
        warned_3d: &mut HashSet<FragmentId>,
    ) -> Result<Self, Error> {
        let viewport = frame.viewport;
        let scale = viewport.scale as f32;
        let list = &frame.frame.display_list;
        let props = &frame.frame.property_trees;
        let mut scissor = Vec::with_capacity(props.clips.len());
        let mut clips = Vec::with_capacity(props.clips.len());
        for (index, node) in props.clips.iter().enumerate() {
            let mut clip = Clip::zeroed();
            let mut bounds = scissor.get(node.parent.0 as usize).copied().unwrap_or([
                0,
                0,
                viewport.device[0],
                viewport.device[1],
            ]);
            clip.flags[0] = node.parent.0;
            let world = matrices[node.space.0 as usize];
            if let Some(inverse) = inverse_plane(world) {
                clip.inverse = inverse;
                match &node.shape {
                    Some(ClipShape::RoundedRect(shape)) => {
                        let shape = snap_shape(*shape, world, scale);
                        clip.shape = rect(shape.rect);
                        clip.radii = radii(shape);
                        // Square overflow takes the same scissor fast path as a rect.
                        if clip.radii == [[0.0; 4]; 2] {
                            bounds = scissor_rect(bounds, shape.rect, world, scale);
                        }
                    }
                    Some(ClipShape::Rect(shape)) => {
                        let shape = snap_box(*shape, world, scale);
                        clip.shape = rect(shape);
                        bounds = scissor_rect(bounds, shape, world, scale);
                    }
                    Some(ClipShape::AxisAligned { rect: shape, axes }) => {
                        clip.shape = rect(snap_box(*shape, world, scale));
                        clip.flags[1..].copy_from_slice(&[1, axes[0] as u32, axes[1] as u32]);
                    }
                    Some(ClipShape::Path(..)) => {
                        if let Some(sprite) = paths.clips[index] {
                            clip.shape = rect(sprite.bounds);
                            clip.texels = sprite.texels.map(|p| p as f32);
                            clip.flags[1] = 2;
                            clip.flags[2] = sprite.aligned as u32;
                        } else {
                            clip.flags[1] = 3;
                        }
                    }
                    None => {}
                }
            } else {
                clip.flags[1] = 3;
            }
            scissor.push(bounds);
            clips.push(clip);
        }
        let ramps = Ramps::new(device, queue, list, placeholder)?;
        let mut scene = Self {
            instances: Vec::new(),
            batches: Vec::new(),
            textures: vec![placeholder.clone(), paths.view.clone(), ramps.view],
            matrices,
            clips,
            masks: Vec::new(),
        };
        let prefix = frame.frame.resource_updates;
        let full = [0, 0, viewport.device[0], viewport.device[1]];
        let order = depth::paint_order(list, props, &scene.matrices, warned_3d);
        let scrolls = &props.scrolls;
        for (position, &index) in order.iter().enumerate() {
            let item = &list[index];
            let props_ref = item.properties;
            let stop = clip_stop(
                &props.clips,
                props_ref.clip,
                props.effects[props_ref.effect.0 as usize].clip,
            );
            let scissor = if stop == ClipId(0) {
                scissor[props_ref.clip.0 as usize]
            } else {
                full
            };
            if scissor[2] == 0 || scissor[3] == 0 {
                continue;
            }
            let mut draw = Instance::new(inflate(item.bounds, 1.0 / scale), props_ref, 0);
            draw.clip_stop[0] = stop.0;
            let props = props_ref;
            match &item.primitive {
                Primitive::RoundedRect { shape, color } => {
                    let mut shape = *shape;
                    // Snap box edges in device-aligned paint spaces. Transforms
                    // that move the box off the device grid retain their geometry.
                    if pixel_aligned(scene.matrices[props.transform.0 as usize], scale) {
                        let snapped = snap_rect(shape.rect, scale);
                        if snapped.size.width <= 0.0 || snapped.size.height <= 0.0 {
                            continue;
                        }
                        shape = RoundedRect::new(snapped, shape.radii);
                        draw.bounds = rect(inflate(snapped, 1.0 / scale));
                    }
                    draw.shape(shape);
                    draw.colors[0] = srgb(*color);
                    scene.push(draw, props.effect, 0, scissor);
                }
                Primitive::Scrollbar { scroll, bar } => {
                    let world = scene.matrices[props.transform.0 as usize];
                    bar.paint(
                        item.bounds,
                        &scrolls[scroll.0 as usize],
                        scrolls[scroll.0 as usize].scrollbar_interaction[bar.slot()],
                        scale,
                        |mark| {
                            let (shape, color, sides) = match mark {
                                ScrollbarMark::Box {
                                    shape,
                                    color,
                                    border,
                                } => (shape, color, border),
                                ScrollbarMark::Arrow { arrow, color } => {
                                    let button = snap_box(arrow.button, world, scale);
                                    let mut part = draw;
                                    part.bounds = rect(inflate(button, 1.0 / scale));
                                    part.arrow(button, arrow, srgb(color));
                                    scene.push(part, props.effect, 0, scissor);
                                    return;
                                }
                            };
                            if shape.rect.size.width <= 0.0 || shape.rect.size.height <= 0.0 {
                                return;
                            }
                            let shape = snap_shape(shape, world, scale);
                            let mut part = draw;
                            part.bounds = rect(inflate(shape.rect, 1.0 / scale));
                            if color.rgba[3] > 0.0 {
                                part.shape(shape);
                                part.colors[0] = srgb(color);
                                scene.push(part, props.effect, 0, scissor);
                            }
                            if sides.iter().any(|side| side.width > 0.0)
                                && let Some(border) =
                                    border_instance(part, shape, sides, world, scale)
                            {
                                scene.push(border, props.effect, 0, scissor);
                            }
                        },
                    );
                }
                Primitive::Border { shape, sides } => {
                    let world = scene.matrices[props.transform.0 as usize];
                    if let Some(border) = border_instance(draw, *shape, *sides, world, scale) {
                        scene.push(border, props.effect, 0, scissor);
                    }
                }
                Primitive::Shadow { shape, shadow } => {
                    draw.flags[2] = 2;
                    draw.flags[3] = shadow.inset as u32;
                    // Knocking out the full rounded box and then painting its
                    // opaque background antialiases the same edge twice. Keep
                    // one device pixel of overlap only when the next draw covers
                    // that exact box in the same paint space.
                    let world = scene.matrices[props.transform.0 as usize];
                    let knockout = if !shadow.inset
                        && pixel_aligned(world, scale)
                        && let Some(&next) = order.get(position + 1)
                        && let fill = &list[next]
                        && fill.document == item.document
                        && fill.id.0 == item.id.0
                        && fill.properties == item.properties
                        && let Primitive::RoundedRect {
                            shape: background,
                            color,
                        } = &fill.primitive
                        && background == shape
                        && color.rgba[3] == 1.0
                        && let snapped = snap_shape(*shape, world, scale)
                        && snapped.radii.iter().any(|radius| radius.width > 0.0)
                        && snapped.rect.size.width.min(snapped.rect.size.height) * scale > 2.0
                    {
                        snapped.inset([1.0 / scale; 4])
                    } else {
                        *shape
                    };
                    draw.inner(knockout);
                    let mut shifted = shape.inset(
                        [if shadow.inset {
                            shadow.spread
                        } else {
                            -shadow.spread
                        }; 4],
                    );
                    shifted.rect.origin.x += shadow.offset.x;
                    shifted.rect.origin.y += shadow.offset.y;
                    draw.shape(shifted);
                    draw.colors[0] = srgb(shadow.color);
                    draw.params[0] = shadow.blur * 0.5;
                    scene.push(draw, props.effect, 0, scissor);
                }
                Primitive::GradientRamp {
                    shape,
                    key,
                    geometry,
                    stop_range,
                    repeating,
                } => {
                    let resource =
                        resources.get(item.document, ResourceKey::Gradient(*key), prefix)?;
                    let place = &resource.levels[0];
                    let shape =
                        snap_shape(*shape, scene.matrices[props.transform.0 as usize], scale);
                    draw.gradient(shape, *geometry, *stop_range, *repeating);
                    draw.texels = place.rect.map(|p| p as f32);
                    let texture = scene.bind_texture(&place.view);
                    scene.push(draw, props.effect, texture, scissor);
                }
                Primitive::BackgroundImage {
                    shape,
                    origin,
                    layer,
                } => match layer.image {
                    BackgroundImage::Gradient(_) => {
                        if let Some(ramp) = ramps.rows.get(&index) {
                            let shape = snap_shape(
                                *shape,
                                scene.matrices[props.transform.0 as usize],
                                scale,
                            );
                            draw.gradient(shape, ramp.geometry, ramp.range, ramp.repeating);
                            draw.flags[3] |= UNBLENDED_RAMP;
                            draw.tile(ramp.tile);
                            draw.texels = [0.0, ramp.row as f32, RAMP_WIDTH as f32, 1.0];
                            scene.push(draw, props.effect, 2, scissor);
                        }
                    }
                    BackgroundImage::Image(key) => {
                        let resource =
                            resources.get(item.document, ResourceKey::Image(key), prefix)?;
                        let [_, _, w, h] = resource.levels[0].rect;
                        let intrinsic = Size {
                            width: w as f32,
                            height: h as f32,
                        };
                        if let Some(tile) = tile(layer, *origin, Some(intrinsic)) {
                            let src = Rect::new(0.0, 0.0, intrinsic.width, intrinsic.height);
                            let world = scene.matrices[props.transform.0 as usize];
                            let level =
                                mip_level(src, tile.rect, world, scale, SamplingMode::Linear);
                            let placed = &resource.levels[level.min(resource.levels.len() - 1)];
                            draw.flags[2] = 4;
                            draw.flags[3] = 1;
                            draw.shape(snap_shape(*shape, world, scale));
                            draw.tile(tile);
                            draw.texels = placed.rect.map(|p| p as f32);
                            draw.sample_rect = draw.texels;
                            let texture = scene.bind_texture(&placed.view);
                            scene.push(draw, props.effect, texture, scissor);
                        }
                    }
                },
                Primitive::Backdrop => {
                    draw.shape(RoundedRect::new(item.bounds, Default::default()));
                    scene.push(draw, props.effect, 0, scissor);
                }
                Primitive::Image(image) => {
                    let canvas;
                    let levels = match image.source {
                        ImageSource::Decoded(key) => resources
                            .get(item.document, ResourceKey::Image(key), prefix)?
                            .levels
                            .as_slice(),
                        ImageSource::Canvas { id, .. } => {
                            canvas = resources.canvas_placement(
                                device,
                                queue,
                                item.document,
                                id,
                                prefix,
                            );
                            canvas.as_slice()
                        }
                    };
                    let Some(original) = levels.first() else {
                        continue;
                    };
                    let world = scene.matrices[props.transform.0 as usize];
                    let level = mip_level(image.src, image.dst, world, scale, image.sampling);
                    let placed = &levels[level.min(levels.len() - 1)];
                    draw.flags[2] = 4;
                    draw.flags[3] = (image.sampling == SamplingMode::Linear) as u32;
                    if matches!(image.source, ImageSource::Canvas { .. }) {
                        draw.flags[3] |= 2;
                    }
                    draw.bounds = rect(item.bounds);
                    draw.shape = rect(image.dst);
                    draw.texels = placed.rect.map(|p| p as f32);
                    let sx = placed.rect[2] as f32 / original.rect[2] as f32;
                    let sy = placed.rect[3] as f32 / original.rect[3] as f32;
                    draw.sample_rect = [
                        draw.texels[0] + image.src.origin.x * sx,
                        draw.texels[1] + image.src.origin.y * sy,
                        image.src.size.width * sx,
                        image.src.size.height * sy,
                    ];
                    let texture = scene.bind_texture(&placed.view);
                    scene.push(draw, props.effect, texture, scissor);
                }
                Primitive::GlyphRun(run) => {
                    for &(key, position) in &run.glyphs {
                        let resource =
                            resources.get(item.document, ResourceKey::Glyph(key), prefix)?;
                        let Some(placed) = resource.levels.first() else {
                            continue;
                        };
                        let [bx, by] = resource.bearing.map(|v| v as f32);
                        let [x, y, w, h] = placed.rect.map(|p| p as f32);
                        let [anchor_x, anchor_y] = key.device_origin(position);
                        let dst = Rect::new(
                            (anchor_x + bx) / scale,
                            (anchor_y - by) / scale,
                            w / scale,
                            h / scale,
                        );
                        draw.flags[2] = match resource.format {
                            BitmapFormat::Rgba8SrgbPremultiplied => 4,
                            BitmapFormat::R8Coverage => 5,
                            BitmapFormat::R8Alpha => 8,
                        };
                        draw.flags[3] = 1;
                        draw.bounds = rect(dst);
                        draw.shape = draw.bounds;
                        draw.texels = [x, y, w, h];
                        draw.sample_rect = draw.texels;
                        draw.colors[0] = srgb(run.color);
                        let texture = scene.bind_texture(&placed.view);
                        scene.push(draw, props.effect, texture, scissor);
                    }
                }
                Primitive::Path(_) => {
                    if let Some(sprite) = paths.items[index] {
                        draw.flags[2] = 6;
                        draw.flags[3] = sprite.aligned as u32;
                        draw.bounds = rect(sprite.bounds);
                        draw.shape = draw.bounds;
                        draw.texels = sprite.texels.map(|p| p as f32);
                        scene.push(draw, props.effect, 1, scissor);
                    }
                }
            }
        }
        let viewport_rect = Rect::new(0.0, 0.0, full[2] as f32 / scale, full[3] as f32 / scale);
        for (index, effect) in props.effects.iter().enumerate() {
            let ancestor = props.effects[effect.parent.0 as usize].clip;
            let stop = clip_stop(&props.clips, effect.clip, ancestor);
            let basic = PropertyRefs {
                clip: effect.clip,
                ..Default::default()
            };
            let composite = (index != 0 && effect.clip != stop).then(|| {
                scene.push_mask(
                    RoundedRect::new(viewport_rect, Default::default()),
                    basic,
                    stop,
                    scale,
                )
            });
            let backdrop = (index != 0 && !effect.backdrop.is_empty()).then(|| {
                let refs = PropertyRefs {
                    transform: effect.space,
                    ..basic
                };
                scene.push_mask(effect.bounds, refs, stop, scale)
            });
            scene.masks.push(Masks {
                composite,
                backdrop,
            });
        }
        Ok(scene)
    }

    fn push_mask(
        &mut self,
        shape: RoundedRect,
        refs: PropertyRefs,
        stop: ClipId,
        scale: f32,
    ) -> u32 {
        let mut draw = Instance::new(inflate(shape.rect, 1.0 / scale), refs, 0);
        draw.colors[0] = [1.0; 4];
        draw.clip_stop[0] = stop.0;
        draw.shape(shape);
        let index = self.instances.len() as u32;
        self.instances.push(draw);
        index
    }

    fn bind_texture(&mut self, view: &wgpu::TextureView) -> usize {
        self.textures
            .iter()
            .position(|known| known == view)
            .unwrap_or_else(|| {
                self.textures.push(view.clone());
                self.textures.len() - 1
            })
    }

    // An effect owns its clip, so a small icon under opacity can have a
    // viewport-sized batch scissor. On software adapters avoid running the
    // mask and composite shaders for every pixel of every such group.
    pub(super) fn bound_effect_batches(&mut self, scale: f32) {
        for batch in &mut self.batches {
            if batch.effect == EffectId(0) {
                continue;
            }
            let range = batch.indices.start as usize..batch.indices.end as usize;
            batch.scissor =
                quad_scissor(batch.scissor, &self.instances[range], &self.matrices, scale);
        }
    }

    fn push(&mut self, instance: Instance, effect: EffectId, texture: usize, scissor: [u32; 4]) {
        let index = self.instances.len() as u32;
        self.instances.push(instance);
        if let Some(last) = self.batches.last_mut()
            && last.effect == effect
            && last.texture == texture
            && last.scissor == scissor
        {
            last.indices.end += 1;
        } else {
            self.batches.push(Batch {
                indices: index..index + 1,
                effect,
                texture,
                scissor,
            });
        }
    }
}

fn clip_stop(clips: &[oxreact_paint::ClipNode], mut clip: ClipId, ancestor: ClipId) -> ClipId {
    while clip != ancestor && clip != ClipId(0) {
        clip = clips[clip.0 as usize].parent;
    }
    clip
}

fn rect(rect: Rect) -> [f32; 4] {
    [
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    ]
}

fn radii(shape: RoundedRect) -> [[f32; 4]; 2] {
    let [tl, tr, br, bl] = shape.radii;
    [
        [tl.width, tl.height, tr.width, tr.height],
        [br.width, br.height, bl.width, bl.height],
    ]
}

fn inflate(rect: Rect, padding: f32) -> Rect {
    Rect::new(
        rect.origin.x - padding,
        rect.origin.y - padding,
        rect.size.width + 2.0 * padding,
        rect.size.height + 2.0 * padding,
    )
}

fn pixel_aligned(world: Matrix, scale: f32) -> bool {
    world[0] == [1.0, 0.0, 0.0, 0.0]
        && world[1] == [0.0, 1.0, 0.0, 0.0]
        && world[3][3] == 1.0
        && (world[3][0] * scale).fract() == 0.0
        && (world[3][1] * scale).fract() == 0.0
}

fn snap_rect(rect: Rect, scale: f32) -> Rect {
    // Blink rounds each edge independently, with half pixels towards +infinity.
    let px = |value: f32| (f64::from(value) * f64::from(scale) + 0.5).floor() as f32 / scale;
    let x = px(rect.origin.x);
    let y = px(rect.origin.y);
    Rect::new(x, y, px(rect.max_x()) - x, px(rect.max_y()) - y)
}

fn snap_box(rect: Rect, world: Matrix, scale: f32) -> Rect {
    if pixel_aligned(world, scale) {
        snap_rect(rect, scale)
    } else {
        rect
    }
}

fn snap_shape(shape: RoundedRect, world: Matrix, scale: f32) -> RoundedRect {
    let rect = snap_box(shape.rect, world, scale);
    RoundedRect::new(rect, shape.radii)
}

// Use the exact vertex quads (including stroke, shadow and AA inflation),
// never just CSS bounds. Only tighten a batch when every instance is in
// a device-aligned translation. Limit coordinates and leave two device
// pixels on each edge for f32 vertex arithmetic and raster rounding.
fn quad_scissor(clip: [u32; 4], items: &[Instance], matrices: &[Matrix], scale: f32) -> [u32; 4] {
    let [x, y, w, h] = clip;
    let (mut left, mut top, mut right, mut bottom) = (x + w, y + h, x, y);
    for item in items {
        let world = matrices[item.flags[0] as usize];
        let [a, b, width, height] = item.bounds;
        let [tx, ty, _, _] = world[3];
        if !pixel_aligned(world, scale)
            || ![a, b, width, height, tx, ty]
                .iter()
                .all(|n| (n * scale).abs() <= 1_048_576.)
        {
            return clip;
        }
        let edges = |start: f32, length: f32, shift: f32| {
            let a = (start + shift) * scale;
            let b = (start + length + shift) * scale;
            [
                (a.min(b).floor() - 2.) as u32,
                (a.max(b).ceil() + 2.) as u32,
            ]
        };
        let [x0, x1] = edges(a, width, tx);
        let [y0, y1] = edges(b, height, ty);
        left = left.min(x0.max(x));
        top = top.min(y0.max(y));
        right = right.max(x1.min(x + w));
        bottom = bottom.max(y1.min(y + h));
    }
    [
        left,
        top,
        right.saturating_sub(left),
        bottom.saturating_sub(top),
    ]
}

fn scissor_rect(current: [u32; 4], rect: Rect, world: Matrix, scale: f32) -> [u32; 4] {
    if world[0][1] != 0.0
        || world[1][0] != 0.0
        || world[0][3] != 0.0
        || world[1][3] != 0.0
        || world[3][3] <= 0.0
    {
        return current;
    }
    let [x, y, _, w] = world[3];
    let a = [
        (rect.origin.x * world[0][0] + x) * scale / w,
        (rect.origin.y * world[1][1] + y) * scale / w,
    ];
    let b = [
        (rect.max_x() * world[0][0] + x) * scale / w,
        (rect.max_y() * world[1][1] + y) * scale / w,
    ];
    let [x, y, width, height] = current;
    let x0 = (a[0].min(b[0]).floor() as u32).clamp(x, x + width);
    let x1 = (a[0].max(b[0]).ceil() as u32).clamp(x, x + width);
    let y0 = (a[1].min(b[1]).floor() as u32).clamp(y, y + height);
    let y1 = (a[1].max(b[1]).ceil() as u32).clamp(y, y + height);
    [x0, y0, x1 - x0, y1 - y0]
}

/// The colours of the outer and inner halves of the side at `index`, in
/// top, right, bottom, left order. Only groove and ridge sides differ.
fn side_colors(side: oxreact_paint::BorderSide, index: usize) -> [[f32; 4]; 2] {
    let color = srgb(side.color);
    if !side.is_bevel() {
        return [color; 2];
    }
    // Chromium draws a groove or ridge no wider than 1px in its own colour,
    // at every device scale.
    if matches!(side.style, BorderStyle::Groove | BorderStyle::Ridge) && side.width <= 1.0 {
        let plain = if side.current_color {
            bevel(color, true)[1]
        } else {
            color
        };
        return [plain; 2];
    }
    let [dark, light] = bevel(color, side.current_color);
    let top_or_left = index == 0 || index == 3;
    let sunken = matches!(side.style, BorderStyle::Inset | BorderStyle::Groove);
    let outer = if top_or_left == sunken { dark } else { light };
    let inner = match side.style {
        BorderStyle::Groove | BorderStyle::Ridge if outer == dark => light,
        BorderStyle::Groove | BorderStyle::Ridge => dark,
        _ => outer,
    };
    [outer, inner]
}

fn border_style(style: BorderStyle) -> u32 {
    match style {
        BorderStyle::None => 0,
        BorderStyle::Hidden => 1,
        BorderStyle::Solid => 2,
        BorderStyle::Dotted => 3,
        BorderStyle::Dashed => 4,
        BorderStyle::Double => 5,
        BorderStyle::Groove => 6,
        BorderStyle::Ridge => 7,
        BorderStyle::Inset => 8,
        BorderStyle::Outset => 9,
    }
}

fn gradient_geometry(geometry: GradientGeometry) -> (u32, [f32; 4]) {
    match geometry {
        GradientGeometry::Linear { start, end } => (0, [start.x, start.y, end.x, end.y]),
        GradientGeometry::Radial { center, radii } => {
            (1, [center.x, center.y, radii.width, radii.height])
        }
        GradientGeometry::Conic {
            center,
            start_angle,
        } => (2, [center.x, center.y, start_angle, 0.0]),
    }
}

fn mip_level(src: Rect, dst: Rect, world: Matrix, scale: f32, sampling: SamplingMode) -> usize {
    if sampling == SamplingMode::Nearest {
        return 0;
    }
    let project = |p: Point| {
        let w = world[0][3] * p.x + world[1][3] * p.y + world[3][3];
        [
            (world[0][0] * p.x + world[1][0] * p.y + world[3][0]) / w,
            (world[0][1] * p.x + world[1][1] * p.y + world[3][1]) / w,
        ]
    };
    let origin = project(dst.origin);
    let x = project(Point {
        x: dst.max_x(),
        y: dst.origin.y,
    });
    let y = project(Point {
        x: dst.origin.x,
        y: dst.max_y(),
    });
    let distance = |p: [f32; 2]| (p[0] - origin[0]).hypot(p[1] - origin[1]) * scale;
    (src.size.width / distance(x))
        .max(src.size.height / distance(y))
        .log2()
        .max(0.0) as usize
}

struct Ramp {
    row: u32,
    range: [f32; 2],
    geometry: GradientGeometry,
    repeating: bool,
    tile: Tile,
}

struct Ramps {
    rows: HashMap<usize, Ramp>,
    view: wgpu::TextureView,
}

impl Ramps {
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        list: &[oxreact_paint::DisplayItem],
        placeholder: &wgpu::TextureView,
    ) -> Result<Self, Error> {
        let mut rows = HashMap::new();
        let mut data = Vec::new();
        for (index, item) in list.iter().enumerate() {
            let Primitive::BackgroundImage { layer, origin, .. } = &item.primitive else {
                continue;
            };
            let BackgroundImage::Gradient(value) = &layer.image else {
                continue;
            };
            let Some(tile) = tile(layer, *origin, None) else {
                continue;
            };
            let gradient = resolve_gradient(value, tile.rect);
            let row = (data.len() / (RAMP_WIDTH * 4)) as u32;
            let (range, bytes) = gradient_ramp(&gradient);
            data.extend(bytes);
            rows.insert(
                index,
                Ramp {
                    row,
                    range,
                    geometry: gradient.geometry,
                    repeating: gradient.repeating,
                    tile,
                },
            );
        }

        if rows.is_empty() {
            return Ok(Self {
                rows,
                view: placeholder.clone(),
            });
        }
        let height = (data.len() / (RAMP_WIDTH * 4)) as u32;
        if height > device.limits().max_texture_dimension_2d {
            return Err("frame gradient ramps exceed the atlas extent".into());
        }
        let width = RAMP_WIDTH as u32;
        let texture = texture(device, [width, height], SCENE_FORMAT);
        queue.write_texture(
            texture.as_image_copy(),
            &data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            extent(width, height),
        );
        crate::uploads::record(data.len() as u64);
        Ok(Self {
            rows,
            view: texture.create_view(&Default::default()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_batch_scissor_includes_all_quads_or_falls_back() {
        let mut matrix = [
            [1., 0., 0., 0.],
            [0., 1., 0., 0.],
            [0., 0., 1., 0.],
            [5., -2., 0., 1.],
        ];
        let item = |bounds| Instance {
            bounds,
            ..Instance::zeroed()
        };
        let clip = [10, 10, 790, 590];
        let icons = [item([1., 2., 24., 24.]), item([26., 40., 8., 5.])];
        assert_eq!(quad_scissor(clip, &icons, &[matrix], 2.), [10, 10, 70, 78]);
        let outside = quad_scissor(clip, &[item([500., 300., 10., 10.])], &[matrix], 2.);
        assert_eq!(outside[2], 0);
        matrix[0][3] = 0.125;
        assert_eq!(quad_scissor(clip, &icons, &[matrix], 2.), clip);
    }
}
