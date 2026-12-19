// SPDX-License-Identifier: MIT
//! Decode and execute document-thread Canvas 2D commands on the render device.

mod compound;
mod hairline;
mod wire;

pub use hairline::draw_hairline;

use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::Arc,
};

use oxreact_types::{DocumentId, NodeId, fragment::Filter, render::FontInstanceId};
use skrifa::raw::{FileRef, TableProvider};
use vello::{
    Glyph, Scene,
    kurbo::{Affine, BezPath, Cap, Join, Rect, Shape, Stroke, Vec2},
    peniko::{
        Blob, Brush, Color, Compose, Fill, FontData, ImageAlphaType, ImageBrush, ImageData,
        ImageFormat, ImageQuality, ImageSampler,
    },
};

use wire::{Command, Draw, Run};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Source {
    Canvas(NodeId),
    Decoded(u32),
}

/// Ordered canvas pixels. A resize needs no device allocation until a
/// draw actually produces pixels. A spilled image is straight RGBA8 and
/// can be sampled directly by Vello without restoring a persistent texture.
#[derive(Clone, Debug)]
pub enum Bitmap {
    Blank([u32; 2]),
    Resident(wgpu::Texture),
    Spilled(ImageData),
}

impl Bitmap {
    pub fn size(&self) -> [u32; 2] {
        match self {
            Self::Blank(size) => *size,
            Self::Resident(texture) => [texture.width(), texture.height()],
            Self::Spilled(image) => [image.width, image.height],
        }
    }
}

/// GPU image at the ordered draw's source version. Decoded images may occupy
/// part of an atlas page, while canvas snapshots own their entire texture.
#[derive(Debug, PartialEq, Eq)]
pub struct Image {
    pub texture: wgpu::Texture,
    pub origin: [u32; 2],
    pub size: [u32; 2],
    pub premultiplied: bool,
}

#[derive(Clone, Debug)]
pub struct Font {
    data: FontData,
    size: f32,
    coords: Arc<[i16]>,
    /// Color glyphs already carry their own paint and bypass the grayscale correction.
    color: bool,
}

impl Font {
    pub fn new(bytes: Arc<[u8]>, index: u32, size: f32, coords: Arc<[i16]>) -> Result<Self, Error> {
        if !size.is_finite() || size <= 0.0 {
            return Err("invalid canvas font size".into());
        }
        let face = match FileRef::new(&bytes)? {
            FileRef::Collection(fonts) => fonts.get(index)?,
            FileRef::Font(font) if index == 0 => font,
            FileRef::Font(_) => return Err("canvas font index is outside its collection".into()),
        };
        let color = face.colr().is_ok() || face.sbix().is_ok() || face.cbdt().is_ok();
        Ok(Self {
            data: FontData::new(Blob::new(Arc::new(bytes)), index),
            size,
            coords,
            color,
        })
    }
}

#[derive(Debug)]
pub enum TextPaint {
    Solid([f32; 4]),
    Texture(wgpu::Texture),
}

pub trait Inputs {
    fn image(&self, source: Source) -> Option<Image>;

    fn canvas_bitmap(&self, id: NodeId) -> Option<&Bitmap>;

    fn font(&self, id: FontInstanceId) -> Option<Font>;

    /// Apply the document renderer's grayscale coverage transfer to an
    /// isolated glyph mask, using the text paint's sRGB color per pixel.
    fn colorize_text(&self, mask: wgpu::Texture, paint: TextPaint) -> wgpu::Texture;

    /// Filter an isolated drawing operation in bitmap coordinates. Texture
    /// input and output have straight RGBA8 alpha, as used by Vello.
    fn filter(&self, source: wgpu::Texture, filters: &[Filter]) -> wgpu::Texture;
}

/// Mutable drawing context. The resident bitmap and draw state advance
/// together only after a validated submit finishes encoding.
#[derive(Clone, Debug, Default)]
pub struct Context {
    state: State,
    stack: Vec<State>,
    path: BezPath,
}

#[derive(Clone, Debug)]
struct State {
    matrix: Affine,
    fill: Brush,
    stroke: Brush,
    outline: Stroke,
    alpha: f32,
    compose: Compose,
    quality: ImageQuality,
    clips: Vec<(Arc<BezPath>, Fill)>,
    filters: Arc<[Filter]>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            matrix: Affine::IDENTITY,
            fill: Color::BLACK.into(),
            stroke: Color::BLACK.into(),
            outline: Stroke::new(1.0)
                .with_caps(Cap::Butt)
                .with_join(Join::Miter)
                .with_miter_limit(10.0),
            alpha: 1.0,
            compose: Compose::SrcOver,
            quality: ImageQuality::Medium,
            clips: Vec::new(),
            filters: Arc::new([]),
        }
    }
}

/// The canvas renderer of one window. It owns the window's only Vello
/// renderer, which also draws the document's vector paths (see
/// [`Renderer::vello_mut`]): Vello keeps about 165 MiB of working buffers per
/// renderer for as long as it lives, so every document and every route shares
/// this one and it is dropped while nothing draws ([`Renderer::release_vello`]).
pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    vello: Option<vello::Renderer>,
    documents: HashMap<DocumentId, DocumentState>,
}

/// What the renderer keeps for one document: its source images registered
/// with Vello, and the fonts already reported missing.
#[derive(Default)]
struct DocumentState {
    missing_fonts: HashSet<FontInstanceId>,
    cached_images: HashMap<Source, (Image, ImageData)>,
}

impl fmt::Debug for Renderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanvasRenderer").finish_non_exhaustive()
    }
}

/// Vello options for a renderer on `device`.
///
/// WARP, Direct3D 12's software adapter ("Microsoft Basic Render Driver", the
/// only D3D12 adapter in VMs without a D3D12 GPU driver), jumps to a null
/// address while executing Vello's `flatten` compute shader, with either the
/// FXC or the DXC shader compiler. On WARP, Vello therefore runs the stages
/// before fine rasterization on the CPU, which is where WARP runs them anyway.
///
/// On OpenGL/GLES, `wgpu-hal` serializes context activation behind a single
/// EGL context lock; initializing Vello shaders on one thread avoids cross-
/// thread `eglMakeCurrent` contention across drivers.
pub fn vello_options(device: &wgpu::Device) -> vello::RendererOptions {
    let info = device.adapter_info();
    let defaults = vello::RendererOptions::default();
    vello::RendererOptions {
        antialiasing_support: vello::AaSupport::area_only(),
        use_cpu: vello_stages_on_cpu(info.backend, info.device_type),
        num_init_threads: vello_init_threads(info.backend, defaults.num_init_threads),
        ..defaults
    }
}

fn vello_stages_on_cpu(backend: wgpu::Backend, device_type: wgpu::DeviceType) -> bool {
    backend == wgpu::Backend::Dx12 && device_type == wgpu::DeviceType::Cpu
}

fn vello_init_threads(
    backend: wgpu::Backend,
    default: Option<std::num::NonZeroUsize>,
) -> Option<std::num::NonZeroUsize> {
    if backend == wgpu::Backend::Gl {
        std::num::NonZeroUsize::new(1)
    } else {
        default
    }
}

impl Renderer {
    /// A renderer with its Vello renderer already built.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Self, Error> {
        let mut renderer = Self::lazy(device, queue);
        renderer.vello_mut()?;
        Ok(renderer)
    }

    /// A renderer that builds its Vello renderer when first needed.
    pub fn lazy(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self {
            device: device.clone(),
            queue: queue.clone(),
            vello: None,
            documents: HashMap::new(),
        }
    }

    /// Use an already built Vello renderer, such as the one startup validated.
    pub fn install_vello(&mut self, vello: vello::Renderer) {
        self.vello = Some(vello);
    }

    /// The window's Vello renderer, built on first use.
    pub fn vello_mut(&mut self) -> Result<&mut vello::Renderer, Error> {
        if self.vello.is_none() {
            self.vello = Some(vello::Renderer::new(
                &self.device,
                vello_options(&self.device),
            )?);
        }
        Ok(self.vello.as_mut().expect("Vello is initialized"))
    }

    /// Whether a Vello renderer, and the buffers it pools, currently exists.
    pub fn has_vello(&self) -> bool {
        self.vello.is_some()
    }

    /// Drop the Vello renderer and everything registered with it. The next
    /// draw builds a new one; bitmaps live in the caller's textures, so no
    /// pixels are lost.
    pub fn release_vello(&mut self) {
        for document in self.documents.values_mut() {
            document.cached_images.clear();
        }
        self.vello = None;
    }

    /// Forget everything the renderer holds for a retired document.
    pub fn retire_document(&mut self, document: DocumentId) {
        if let Some(state) = self.documents.remove(&document)
            && let Some(vello) = &mut self.vello
        {
            for (_, image) in state.cached_images.into_values() {
                vello.unregister_texture(image);
            }
        }
    }

    /// Replay consecutive streams into a fresh bitmap version. State-only submits
    /// return no replacement and keep the last bitmap version visible.
    pub fn submit<'a>(
        &mut self,
        document: DocumentId,
        id: NodeId,
        context: &mut Context,
        bitmap: &Bitmap,
        streams: impl Iterator<Item = &'a [u8]>,
        inputs: &impl Inputs,
    ) -> Result<Option<wgpu::Texture>, Error> {
        self.vello_mut()?;
        let mut next = context.clone();
        let mut playback = Playback {
            renderer: self,
            document,
            inputs,
            id,
            bitmap: bitmap.clone(),
            scene: Scene::new(),
            overrides: Vec::new(),
            images: HashMap::new(),
            pending: false,
            changed: false,
        };
        for stream in streams {
            playback.play(wire::decode(stream)?, &mut next)?;
        }
        playback.finish_batch()?;
        *context = next;
        Ok(match &playback.bitmap {
            Bitmap::Resident(texture) if playback.changed => Some(texture.clone()),
            _ => None,
        })
    }

    /// Forget a source whose bitmap was replaced or freed by the queue.
    pub fn forget(&mut self, document: DocumentId, source: Source) {
        let cached = self
            .documents
            .get_mut(&document)
            .and_then(|state| state.cached_images.remove(&source));
        if let Some((_, image)) = cached
            && let Some(vello) = &mut self.vello
        {
            vello.unregister_texture(image);
        }
    }

    fn cached_image(&mut self, document: DocumentId, source: Source, pixels: Image) -> ImageData {
        if let Some((current, image)) = self
            .documents
            .get(&document)
            .and_then(|state| state.cached_images.get(&source))
            && *current == pixels
        {
            return image.clone();
        }
        self.forget(document, source);
        let image = self.register(&pixels);
        self.documents
            .entry(document)
            .or_default()
            .cached_images
            .insert(source, (pixels, image.clone()));
        image
    }

    /// The Vello renderer for a submit in progress, which built it first.
    fn vello(&mut self) -> &mut vello::Renderer {
        self.vello.as_mut().expect("a submit builds Vello first")
    }

    fn register(&mut self, image: &Image) -> ImageData {
        let [width, height] = image.size;
        let image_data = ImageData {
            data: Blob::new(Arc::new([])),
            format: ImageFormat::Rgba8,
            alpha_type: if image.premultiplied {
                ImageAlphaType::AlphaPremultiplied
            } else {
                ImageAlphaType::Alpha
            },
            width,
            height,
        };
        self.vello().override_image(
            &image_data,
            Some(wgpu::TexelCopyTextureInfoBase {
                texture: image.texture.clone(),
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: image.origin[0],
                    y: image.origin[1],
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            }),
        );
        image_data
    }

    fn render(&mut self, scene: &Scene, size: [u32; 2]) -> Result<wgpu::Texture, Error> {
        let [width, height] = size;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("oxreact canvas bitmap"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let Self {
            device,
            queue,
            vello,
            documents,
        } = self;
        let vello = vello.as_mut().expect("a submit builds Vello first");
        vello.render_to_texture(
            device,
            queue,
            scene,
            &texture.create_view(&Default::default()),
            &vello::RenderParams {
                base_color: Color::TRANSPARENT,
                width,
                height,
                antialiasing_method: vello::AaConfig::Area,
            },
        )?;
        // Vello 0.12 takes a fast path for patchless scenes (such as solid
        // paths or text coverage masks) that returns an empty atlas size and
        // replaces its persistent image atlas with a 1x1 texture without
        // invalidating ImageCache residency. Re-mark cached overrides dirty so
        // the next scene that samples them copies them back into the new atlas.
        if scene.encoding().resources.patches.is_empty() {
            // The atlas is the window's, so every document's overrides need
            // copying back, not only the document being drawn.
            for state in documents.values() {
                for (_, image) in state.cached_images.values() {
                    vello.mark_override_image_dirty(image);
                }
            }
        }
        Ok(texture)
    }
}

struct Playback<'a, I> {
    renderer: &'a mut Renderer,
    document: DocumentId,
    inputs: &'a I,
    id: NodeId,
    bitmap: Bitmap,
    scene: Scene,
    overrides: Vec<ImageData>,
    images: HashMap<Source, ImageData>,
    pending: bool,
    changed: bool,
}

impl<I: Inputs> Playback<'_, I> {
    fn play(&mut self, commands: Vec<Command<'_>>, context: &mut Context) -> Result<(), Error> {
        let mut paths = HashMap::new();
        let mut paints = HashMap::new();
        let mut previous = self.pending;
        for command in commands {
            let state = &mut context.state;
            // State and path commands always run. Defer rasterizing the
            // previous stream until we know whether the next draw erases
            // it. Preserve the normal RGBA8 boundary for partial updates.
            if previous
                && matches!(
                    command,
                    Command::DrawRect(..)
                        | Command::Image(..)
                        | Command::DrawPath(Draw::Fill | Draw::Stroke, ..)
                        | Command::Text(..)
                        | Command::Pixels(..)
                )
            {
                if !matches!(command, Command::DrawRect(Draw::Clear, rect)
                    if state.clears_bitmap(rect, self.bounds()))
                {
                    self.finish_batch()?;
                }
                previous = false;
            }
            match command {
                Command::Save => context.stack.push(state.clone()),
                Command::Restore => {
                    if let Some(frame) = context.stack.pop() {
                        *state = frame;
                    }
                }
                Command::Begin => context.path.truncate(0),
                Command::Path(command) => command.append(&mut context.path, state.matrix),
                Command::Transform(matrix) => state.matrix = matrix,
                Command::DefinePath(id, path) => {
                    if paths.insert(id, path).is_some() {
                        return Err("duplicate JCV1 path ID".into());
                    }
                }
                Command::DefinePaint(id, paint) => {
                    if paints.insert(id, paint).is_some() {
                        return Err("duplicate JCV1 paint ID".into());
                    }
                }
                Command::SetPaint(stroke, id) => {
                    let paint = paints.get(&id).ok_or("undefined JCV1 paint")?;
                    if stroke {
                        state.stroke = paint.clone()
                    } else {
                        state.fill = paint.clone()
                    }
                }
                Command::DrawPath(draw, id, rule) => {
                    let path = if id == 0 {
                        &context.path
                    } else {
                        paths.get(&id).ok_or("undefined JCV1 path")?
                    };
                    if draw == Draw::Clip {
                        let clip = if id == 0 {
                            path.clone()
                        } else {
                            state.matrix * path
                        };
                        state.clips.push((Arc::new(clip), rule));
                    } else if state.invertible() {
                        // The default path stores points at creation time. Strokes
                        // use the active transform for line width and dash geometry.
                        if id == 0 {
                            self.shape(state, draw, rule, &(state.matrix.inverse() * path))?;
                        } else {
                            self.shape(state, draw, rule, path)?;
                        }
                    }
                }
                Command::DrawRect(draw, rect) if state.invertible() => {
                    if draw == Draw::Clear {
                        self.clear(state, rect);
                    } else if draw == Draw::Stroke && (rect.width() == 0.0 || rect.height() == 0.0)
                    {
                        let mut path = BezPath::new();
                        path.move_to((rect.x0, rect.y0));
                        path.line_to((rect.x1, rect.y1));
                        self.shape(state, draw, Fill::NonZero, &path)?;
                    } else {
                        self.shape(state, draw, Fill::NonZero, &rect)?;
                    }
                }
                Command::Sampling(alpha, compose, quality) => {
                    state.alpha = alpha;
                    state.compose = compose;
                    state.quality = quality;
                }
                Command::Stroke(outline) => state.outline = outline,
                Command::Image(source, src, dst) if state.invertible() => {
                    self.draw_image(state, source, src, dst)?
                }
                Command::Text(stroke, runs) if state.invertible() => {
                    self.text(state, stroke, runs)?
                }
                Command::Pixels(origin, size, rgba) => self.put_pixels(origin, size, rgba),
                Command::Filters(filters) => state.filters = filters.into(),
                Command::DrawRect(..)
                | Command::Image(..)
                | Command::Text(..)
                | Command::IgnoreFilter => {}
            }
        }
        Ok(())
    }

    fn size(&self) -> [u32; 2] {
        self.bitmap.size()
    }

    fn bounds(&self) -> Rect {
        let [w, h] = self.size().map(f64::from);
        Rect::new(0.0, 0.0, w, h)
    }

    fn register_bitmap(&mut self, texture: wgpu::Texture) -> ImageData {
        let image = self.renderer.register(&Image {
            size: [texture.width(), texture.height()],
            texture,
            origin: [0, 0],
            premultiplied: false,
        });
        self.overrides.push(image.clone());
        image
    }

    fn previous_image(&mut self) -> Option<ImageData> {
        match &self.bitmap {
            Bitmap::Resident(texture) => Some(self.register_bitmap(texture.clone())),
            Bitmap::Spilled(image) => Some(image.clone()),
            Bitmap::Blank(_) => None,
        }
    }

    fn begin_batch(&mut self) {
        if !self.pending {
            if let Some(bitmap) = self.previous_image() {
                self.scene.draw_image(
                    image_brush(&bitmap, ImageQuality::Low, 1.0),
                    Affine::IDENTITY,
                );
            }
            self.pending = true;
        }
    }

    fn finish_batch(&mut self) -> Result<(), Error> {
        if self.pending {
            self.bitmap = Bitmap::Resident(self.renderer.render(&self.scene, self.size())?);
            self.scene.reset();
            self.pending = false;
            self.changed = true;
        }
        Ok(())
    }

    fn draw(&mut self, state: &State, operation: impl FnOnce(&mut Scene)) -> Result<(), Error> {
        self.begin_batch();
        let bounds = self.bounds();
        let scene = &mut self.scene;
        push_clips(scene, state);
        if state.compose != Compose::SrcOver {
            push_composite(scene, state.compose, Affine::IDENTITY, &bounds);
        }
        if state.filters.is_empty() {
            operation(scene);
        } else {
            // No clip or destination participates in the filter input. The
            // resulting bitmap is clipped and composited as one draw below.
            let mut isolated = Scene::new();
            operation(&mut isolated);
            let pixels = self.renderer.render(&isolated, self.size())?;
            let filtered = self.inputs.filter(pixels, &state.filters);
            let image = self.register_bitmap(filtered);
            self.scene.draw_image(
                image_brush(&image, ImageQuality::Low, 1.0),
                Affine::IDENTITY,
            );
        }
        if state.compose != Compose::SrcOver {
            self.scene.pop_layer();
        }
        pop_clips(&mut self.scene, state);
        Ok(())
    }

    fn shape(
        &mut self,
        state: &State,
        draw: Draw,
        rule: Fill,
        shape: &impl Shape,
    ) -> Result<(), Error> {
        if draw == Draw::Stroke
            && state.outline.start_cap == Cap::Butt
            && state.outline.end_cap == Cap::Butt
            && let Some((image, transform)) = hairline::rasterize(
                shape,
                &state.outline,
                state.matrix,
                &state.stroke,
                state.alpha,
                self.size(),
            )
        {
            return self.draw(state, |scene| {
                scene.draw_image(image_brush(&image, ImageQuality::Low, 1.0), transform);
            });
        }
        if draw == Draw::Stroke
            && let Some(outline) = compound::outline(shape, &state.outline, state.matrix)
        {
            return self.draw(state, |scene| {
                scene.fill(
                    Fill::NonZero,
                    state.matrix,
                    &state.stroke.clone().multiply_alpha(state.alpha),
                    None,
                    &outline,
                );
            });
        }
        self.draw(state, |scene| {
            if draw == Draw::Stroke {
                scene.stroke(
                    &state.outline,
                    state.matrix,
                    &state.stroke.clone().multiply_alpha(state.alpha),
                    None,
                    shape,
                );
            } else {
                scene.fill(
                    rule,
                    state.matrix,
                    &state.fill.clone().multiply_alpha(state.alpha),
                    None,
                    shape,
                );
            }
        })
    }

    fn clear(&mut self, state: &State, rect: Rect) {
        if rect.width() == 0.0 || rect.height() == 0.0 {
            return;
        }
        let bounds = self.bounds();
        if state.clears_bitmap(rect, bounds) {
            self.scene.reset();
            self.pending = true;
            return;
        }
        self.begin_batch();
        // Erase using the rasterized rectangle's alpha, including antialiasing
        // and the current clip. Vello's Clear operator covers its whole layer.
        push_composite(&mut self.scene, Compose::DestOut, Affine::IDENTITY, &bounds);
        push_clips(&mut self.scene, state);
        self.scene
            .fill(Fill::NonZero, state.matrix, Color::WHITE, None, &rect);
        pop_clips(&mut self.scene, state);
        self.scene.pop_layer();
    }

    fn draw_image(
        &mut self,
        state: &State,
        source: Source,
        src: Rect,
        dst: Rect,
    ) -> Result<(), Error> {
        if src.is_zero_area() || dst.is_zero_area() {
            return Ok(());
        }
        let image = if source == Source::Canvas(self.id) {
            self.finish_batch()?;
            let Some(image) = self.previous_image() else {
                return Ok(());
            };
            image
        } else if let Some(image) = self.images.get(&source) {
            image.clone()
        } else if let Source::Canvas(id) = source
            && let Some(bitmap) = self.inputs.canvas_bitmap(id)
            && !matches!(bitmap, Bitmap::Resident(_))
        {
            let Bitmap::Spilled(image) = bitmap else {
                // A transparent source can still clear destination pixels
                // under copy, source-in and other compositing operations.
                let [w, h] = bitmap.size().map(f64::from);
                if state.compose != Compose::SrcOver
                    && !src.intersect(Rect::new(0., 0., w, h)).is_zero_area()
                {
                    self.draw(state, |_| {})?;
                }
                return Ok(());
            };
            self.images.insert(source, image.clone());
            image.clone()
        } else if let Some(data) = self.inputs.image(source) {
            let image = self.renderer.cached_image(self.document, source, data);
            self.images.insert(source, image.clone());
            image
        } else {
            return Ok(());
        };
        let scale = (dst.width() / src.width(), dst.height() / src.height());
        let map = Affine::translate((dst.x0, dst.y0))
            * Affine::scale_non_uniform(scale.0, scale.1)
            * Affine::translate((-src.x0, -src.y0));
        let viable = src.intersect(Rect::new(
            0.0,
            0.0,
            f64::from(image.width),
            f64::from(image.height),
        ));
        if !viable.is_zero_area() {
            let geometry = map.transform_rect_bbox(viable);
            let brush = image_brush(&image, state.quality, state.alpha);
            self.draw(state, |scene| {
                scene.fill(Fill::NonZero, state.matrix, brush, Some(map), &geometry)
            })?;
        }
        Ok(())
    }

    fn text(&mut self, state: &State, stroke: bool, runs: Vec<Run>) -> Result<(), Error> {
        let runs: Vec<_> = runs
            .into_iter()
            .filter_map(|run| {
                if let Some(font) = self.inputs.font(run.font) {
                    Some((font, run.glyphs))
                } else {
                    if self
                        .renderer
                        .documents
                        .entry(self.document)
                        .or_default()
                        .missing_fonts
                        .insert(run.font)
                    {
                        eprintln!(
                            "oxreact-canvas: unavailable shaped font instance {}",
                            run.font.0
                        );
                    }
                    None
                }
            })
            .collect();
        if runs.is_empty() {
            return Ok(());
        }
        let brush = if stroke { &state.stroke } else { &state.fill };
        let mut text = Scene::new();
        for group in runs.chunk_by(|a, b| a.0.color == b.0.color) {
            if group[0].0.color {
                draw_glyphs(&mut text, state, stroke, brush, state.alpha, group);
                continue;
            }
            let mut coverage = Scene::new();
            let white = Brush::Solid(Color::WHITE);
            draw_glyphs(&mut coverage, state, stroke, &white, 1.0, group);
            let mask = self.renderer.render(&coverage, self.size())?;
            let paint = match brush {
                Brush::Solid(color) => {
                    TextPaint::Solid(color.multiply_alpha(state.alpha).components)
                }
                _ => {
                    let mut layer = Scene::new();
                    let bounds = state.matrix.inverse().transform_rect_bbox(self.bounds());
                    let brush = brush.clone().multiply_alpha(state.alpha);
                    layer.fill(Fill::NonZero, state.matrix, &brush, None, &bounds);
                    TextPaint::Texture(self.renderer.render(&layer, self.size())?)
                }
            };
            let texture = self.inputs.colorize_text(mask, paint);
            let image = self.register_bitmap(texture);
            text.draw_image(
                image_brush(&image, ImageQuality::Low, 1.0),
                Affine::IDENTITY,
            );
        }
        self.draw(state, |scene| scene.append(&text, None))
    }

    fn put_pixels(&mut self, [x, y]: [i32; 2], [width, height]: [u32; 2], rgba: &[u8]) {
        if width == 0 || height == 0 {
            return;
        }
        let offset = Vec2::new(f64::from(x), f64::from(y));
        let rect = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        let translation = Affine::translate(offset);
        let pixels = ImageData {
            data: Blob::new(Arc::new(rgba.to_vec())),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width,
            height,
        };
        self.clear(&State::default(), rect + offset);
        self.scene
            .draw_image(image_brush(&pixels, ImageQuality::Low, 1.0), translation);
    }
}

impl<I> Drop for Playback<'_, I> {
    fn drop(&mut self) {
        for override_image in self.overrides.drain(..) {
            if let Some(vello) = &mut self.renderer.vello {
                vello.unregister_texture(override_image);
            }
        }
    }
}

impl State {
    fn clears_bitmap(&self, rect: Rect, bounds: Rect) -> bool {
        if !self.clips.is_empty() || !self.invertible() || rect.is_zero_area() {
            return false;
        }
        // A transformed bounding box alone would accept a rotated clear
        // that leaves corners untouched. Test the four corners in user space.
        let inverse = self.matrix.inverse();
        let rect = rect.abs();
        [bounds.x0, bounds.x1].into_iter().all(|x| {
            [bounds.y0, bounds.y1].into_iter().all(|y| {
                let point = inverse * vello::kurbo::Point::new(x, y);
                (rect.x0..=rect.x1).contains(&point.x) && (rect.y0..=rect.y1).contains(&point.y)
            })
        })
    }

    fn invertible(&self) -> bool {
        self.matrix.determinant() != 0.0
    }
}

/// Vello hints at positive uniform scale and rounds the baseline, but
/// retains the full horizontal position. Chromium rounds hinted glyphs to
/// the nearest quarter device pixel, with ties towards positive x. Adjust
/// only the draw position so advances and text measurements stay precise.
fn hinted_x(x: f32, matrix: Affine) -> f32 {
    let [sx, ky, kx, sy, tx, _] = matrix.as_coeffs();
    if sx <= 0.0 || sx != sy || kx != 0.0 || ky != 0.0 {
        return x;
    }
    let device = f64::from(x) * sx + tx;
    let phase = (device * 4.0 + 0.5).floor() * 0.25;
    let adjusted = (f64::from(x) + (phase - device) / sx) as f32;
    if adjusted.is_finite() { adjusted } else { x }
}

fn draw_glyphs(
    scene: &mut Scene,
    state: &State,
    stroke: bool,
    brush: &Brush,
    alpha: f32,
    runs: &[(Font, Vec<Glyph>)],
) {
    for (font, glyphs) in runs {
        let glyphs_builder = scene
            .draw_glyphs(&font.data)
            .font_size(font.size)
            .transform(state.matrix)
            .normalized_coords(&font.coords)
            .hint(true)
            .brush(brush)
            .brush_alpha(alpha);
        let positions = glyphs.iter().copied().map(|mut glyph| {
            if !font.color {
                glyph.x = hinted_x(glyph.x, state.matrix);
            }
            glyph
        });
        if stroke {
            glyphs_builder.draw(&state.outline, positions);
        } else {
            glyphs_builder.draw(Fill::NonZero, positions);
        }
    }
}

fn push_composite(scene: &mut Scene, compose: Compose, transform: Affine, clip: &Rect) {
    scene.push_layer(Fill::NonZero, compose, 1.0, transform, clip);
}

fn push_clips(scene: &mut Scene, state: &State) {
    for (path, rule) in &state.clips {
        scene.push_clip_layer(*rule, Affine::IDENTITY, path.as_ref());
    }
}

fn pop_clips(scene: &mut Scene, state: &State) {
    for _ in &state.clips {
        scene.pop_layer();
    }
}

fn image_brush(image: &ImageData, quality: ImageQuality, alpha: f32) -> ImageBrush<&ImageData> {
    ImageBrush {
        image,
        sampler: ImageSampler::new().with_quality(quality).with_alpha(alpha),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_phases_use_the_transformed_origin_only_on_hinted_runs() {
        // With 1/64-pixel increments, Chromium changes a glyph at
        // offsets 8, 24, 40 and 56 within each device pixel.
        for i in -64..=64 {
            let x = i as f32 / 64.0;
            let expected = (i + 8_i32).div_euclid(16) as f32 / 4.0;
            assert_eq!(hinted_x(x, Affine::IDENTITY), expected);
        }
        let scaled = Affine::translate((0.125, 0.0)) * Affine::scale(2.0);
        assert_eq!(hinted_x(0.0, scaled), 0.0625);
        assert_eq!(hinted_x(-0.0625, scaled), -0.0625);
        for matrix in [
            Affine::rotate(0.2),
            Affine::scale_non_uniform(1.0, 2.0),
            Affine::scale(-1.0),
            Affine::scale(0.0),
        ] {
            assert_eq!(hinted_x(0.1, matrix), 0.1);
        }
    }

    #[test]
    fn full_clear_requires_every_bitmap_corner_and_no_clip() {
        let bounds = Rect::new(0., 0., 100., 100.);
        let mut state = State {
            matrix: Affine::scale(2.),
            ..State::default()
        };
        assert!(state.clears_bitmap(Rect::new(50., 50., 0., 0.), bounds));
        assert!(!state.clears_bitmap(Rect::new(0., 0., 49.99, 50.), bounds));
        state.matrix = Affine::translate((50., 50.)) * Affine::rotate(std::f64::consts::FRAC_PI_4);
        assert!(!state.clears_bitmap(Rect::new(-50., -50., 50., 50.), bounds));
        state.matrix = Affine::IDENTITY;
        state.clips.push((Arc::new(BezPath::new()), Fill::NonZero));
        assert!(!state.clears_bitmap(bounds, bounds));
    }

    #[test]
    fn vello_runs_its_pre_fine_stages_on_the_cpu_only_on_warp() {
        use wgpu::{Backend, DeviceType};
        assert!(vello_stages_on_cpu(Backend::Dx12, DeviceType::Cpu));
        for device_type in [
            DeviceType::IntegratedGpu,
            DeviceType::DiscreteGpu,
            DeviceType::VirtualGpu,
            DeviceType::Other,
        ] {
            assert!(!vello_stages_on_cpu(Backend::Dx12, device_type));
        }
        // Lavapipe and other software Vulkan or Metal adapters keep the GPU
        // stages, so Linux and macOS rendering is unchanged.
        for backend in [Backend::Vulkan, Backend::Metal] {
            assert!(!vello_stages_on_cpu(backend, DeviceType::Cpu));
            assert!(!vello_stages_on_cpu(backend, DeviceType::DiscreteGpu));
        }
    }

    #[test]
    fn vello_uses_single_init_thread_on_gl() {
        use std::num::NonZeroUsize;
        use wgpu::Backend;
        assert_eq!(vello_init_threads(Backend::Gl, None), NonZeroUsize::new(1));
        assert_eq!(
            vello_init_threads(Backend::Gl, NonZeroUsize::new(4)),
            NonZeroUsize::new(1)
        );
        assert_eq!(vello_init_threads(Backend::Vulkan, None), None);
        assert_eq!(
            vello_init_threads(Backend::Dx12, NonZeroUsize::new(4)),
            NonZeroUsize::new(4)
        );
    }
}
