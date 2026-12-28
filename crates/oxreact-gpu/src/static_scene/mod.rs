// SPDX-License-Identifier: MIT

mod atlas;
mod background;
mod color;
mod debug;
mod depth;
mod effects;
mod instances;
mod overdraw;
mod paths;
mod resources;
mod tiles;

use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::mpsc,
    time::Duration,
};

use oxreact_paint::{
    CommittedFrame, DRAG_IMAGE_ALPHA, DragOverlay, EffectId, EffectNode, Filter, world_transforms,
};
use oxreact_types::{
    NodeId,
    fragment::{BlendMode, FragmentId},
    render::{DebugOverlays, FrameId, ResourceMessage, ResourceSeq, Viewport},
};
use wgpu::util::DeviceExt;

use self::{
    effects::{Effects, Filters, Params, Surface, Surfaces},
    instances::{Batch, Extent, Masks, Prepared, RasterTransform},
    paths::Paths,
    resources::Resources,
    tiles::{PixelRect, TEXTURE_BUDGET, TileCache, Update, intersection, outset, union},
};
use crate::{
    AdapterPreference, BackendKind, Error, FailureStage, GpuSelectionConfig, GraphicsError,
    SCENE_FORMAT, connect, extent, readback_region, readback_rgba, select_headless_renderer,
    validate_extent,
};

/// GPU renderer for a committed static document and its ordered resources.
pub struct StaticRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter_info: wgpu::AdapterInfo,
    supports_view_formats: bool,
    raster: Raster,
    effects: Effects,
    surfaces: Surfaces,
    resources: Resources,
    placeholder: wgpu::TextureView,
    canvas: oxreact_canvas::Renderer,
    warned_3d: HashSet<FragmentId>,
    tiles: Option<TileCache>,
    tile_stats: TileStats,
    drag_cache: Option<CachedDragImage>,
    /// The tiles the last cached render re-rastered or shifted.
    debug_tiles: Vec<(PixelRect, debug::TileMark)>,
    /// Built on first use by the overdraw overlay and dropped when it is off.
    overdraw: Option<overdraw::Overdraw>,
    atlas_view: Option<atlas::AtlasView>,
    in_flight: Option<wgpu::SubmissionIndex>,
}

struct CachedDragImage {
    id: u64,
    scale_bits: u64,
    size: [u32; 2],
    target: Target,
}

pub use tiles::TileStats;

/// How much memory [`StaticRenderer::trim`] gives back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trim {
    /// The retained tile cache and the drag image: each is a viewport of
    /// targets, rebuilt by the next frame that draws.
    Tiles,
    /// The tiles, and also Vello with the buffers it pools, which the next
    /// path or canvas draw builds again (a pipeline compile, so a hitch).
    All,
}

/// A tightly packed top-down snapshot of the canvas's straight RGBA8 bitmap.
#[derive(Debug)]
pub struct CanvasPixels {
    pub size: [u32; 2],
    pub rgba: Vec<u8>,
}

impl fmt::Debug for StaticRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StaticRenderer")
            .field("adapter", &self.adapter_info.name)
            .field("resource_watermark", &self.resources.watermark())
            .finish_non_exhaustive()
    }
}

impl StaticRenderer {
    pub async fn headless() -> Result<Self, Error> {
        Self::headless_on(AdapterPreference::Auto).await
    }

    pub async fn headless_on(preference: AdapterPreference) -> Result<Self, Error> {
        let config = crate::resolve_selection_config(preference)?;
        Self::headless_with(config).await.map_err(Into::into)
    }

    pub async fn headless_with(config: GpuSelectionConfig) -> Result<Self, GraphicsError> {
        select_headless_renderer(config).await
    }

    /// Use an adapter selected for the eventual surface, or the headless adapter.
    pub async fn new(adapter: &wgpu::Adapter) -> Result<Self, Error> {
        let device_start = crate::StartupSpan::new("device");
        let (device, queue) = connect(adapter).await?;
        drop(device_start);
        Ok(Self::with_device(adapter, device, queue))
    }

    pub(crate) fn with_validated_device(
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        validate_vello: bool,
    ) -> Result<Self, (FailureStage, String)> {
        let val_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let int_scope = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let mut renderer = Self::with_device(adapter, device.clone(), queue);
        if validate_vello {
            let _vello_span = crate::StartupSpan::new("vello-validate");
            match vello::Renderer::new(&device, oxreact_canvas::vello_options(&device)) {
                Ok(vello) => renderer.canvas.install_vello(vello),
                Err(error) => {
                    let _ = pollster::block_on(int_scope.pop());
                    let _ = pollster::block_on(val_scope.pop());
                    return Err((
                        FailureStage::Pipeline,
                        format!("Vello renderer initialization failed: {error}"),
                    ));
                }
            }
        }
        if let Some(error) = pollster::block_on(int_scope.pop()) {
            let _ = pollster::block_on(val_scope.pop());
            return Err((
                FailureStage::Pipeline,
                format!("GPU internal error: {error}"),
            ));
        }
        if let Some(error) = pollster::block_on(val_scope.pop()) {
            return Err((
                FailureStage::Pipeline,
                format!("GPU validation error: {error}"),
            ));
        }
        Ok(renderer)
    }

    pub(crate) fn with_device(
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Self {
        let placeholder =
            resources::texture(&device, [1, 1], SCENE_FORMAT).create_view(&Default::default());
        let pipelines = crate::StartupSpan::new("static-pipelines");
        let raster = Raster::new(&device);
        let effects = Effects::new(&device);
        drop(pipelines);
        let _atlas = crate::StartupSpan::new("atlas-init");
        let supports_view_formats = crate::adapter_supports_view_formats(adapter);
        let canvas = oxreact_canvas::Renderer::lazy(&device, &queue);
        Self {
            raster,
            effects,
            surfaces: Surfaces::default(),
            resources: Resources::new(&device),
            device,
            queue,
            adapter_info: adapter.get_info(),
            supports_view_formats,
            placeholder,
            canvas,
            warned_3d: HashSet::new(),
            tiles: None,
            tile_stats: TileStats::default(),
            drag_cache: None,
            debug_tiles: Vec::new(),
            overdraw: None,
            atlas_view: None,
            in_flight: None,
        }
    }

    /// Give memory back while the window shows nothing new. Nothing visible
    /// or retained by the document is lost: bitmaps, atlases and canvas
    /// textures stay, and the next frame redraws what was dropped.
    pub fn trim(&mut self, level: Trim) {
        let before = crate::startup::enabled().then(|| self.allocated_bytes());
        self.tiles = None;
        self.tile_stats = TileStats::default();
        self.drag_cache = None;
        self.surfaces = Surfaces::default();
        if level == Trim::All {
            self.release_vello();
        }
        // wgpu keeps a dropped resource until it sees the submissions that
        // used it finish, on a later submit or poll, and an idle window makes
        // neither. A failed wait only leaves the memory for that later work.
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(self.submission_timeout()),
        });
        if let Some(before) = before {
            eprintln!(
                "oxreact-trim {level:?} allocator {:?} -> {:?}",
                before,
                self.allocated_bytes()
            );
        }
    }

    fn allocated_bytes(&self) -> Option<(u64, u64)> {
        self.device
            .generate_allocator_report()
            .map(|report| (report.total_allocated_bytes, report.total_reserved_bytes))
    }

    /// Whether the window's Vello renderer, with the working buffers it pools,
    /// currently exists.
    pub fn has_vello(&self) -> bool {
        self.canvas.has_vello()
    }

    /// Drop the window's Vello renderer and its buffers. The next vector path
    /// or canvas draw builds a new one; resource bitmaps are untouched.
    pub fn release_vello(&mut self) {
        self.canvas.release_vello();
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_info.name
    }

    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.adapter_info
    }

    pub fn backend(&self) -> Option<BackendKind> {
        BackendKind::from_wgpu(self.adapter_info.backend)
    }

    /// Maximum wait for a GPU submission on the selected adapter.
    pub fn submission_timeout(&self) -> Duration {
        crate::submission_timeout(self.adapter_info.device_type)
    }

    /// Live RGBA canvas backing textures, excluding host copies and temporary render targets.
    pub fn canvas_texture_bytes(&self) -> u64 {
        self.resources.canvas_bytes
    }

    pub fn applied_resources(&self) -> ResourceSeq {
        self.resources.watermark()
    }

    /// Upload the available ordered queue prefix independently of frame delivery.
    pub fn drain_resources(
        &mut self,
        receiver: &mpsc::Receiver<ResourceMessage>,
    ) -> Result<ResourceSeq, Error> {
        self.resources.drain(
            &self.device,
            &self.queue,
            &self.effects,
            &mut self.canvas,
            receiver,
        )
    }

    pub fn apply_resources(
        &mut self,
        messages: impl IntoIterator<Item = ResourceMessage>,
    ) -> Result<ResourceSeq, Error> {
        self.resources.apply(
            &self.device,
            &self.queue,
            &self.effects,
            &mut self.canvas,
            messages,
            false,
        )
    }

    /// Apply a complete frame prefix. Adjacent writes to one canvas can
    /// share playback because no readback or frame needs an interior prefix.
    pub fn apply_frame_resources(
        &mut self,
        messages: impl IntoIterator<Item = ResourceMessage>,
    ) -> Result<ResourceSeq, Error> {
        self.resources.apply(
            &self.device,
            &self.queue,
            &self.effects,
            &mut self.canvas,
            messages,
            true,
        )
    }

    /// Canvas contexts lost since the last delivery to this window.
    pub fn take_lost_canvases(&mut self) -> Vec<oxreact_types::DocumentNode> {
        self.resources.lost_canvases.take().into_iter().collect()
    }

    /// Read a canvas at an already applied resource prefix. A rectangle may
    /// extend outside the bitmap, where its pixels are transparent black.
    pub fn read_canvas(
        &self,
        id: NodeId,
        prefix: ResourceSeq,
        region: Option<([i32; 2], [u32; 2])>,
    ) -> Result<CanvasPixels, Error> {
        self.read_document_canvas(oxreact_types::DocumentId::ROOT, id, prefix, region)
    }

    pub fn read_document_canvas(
        &self,
        document: oxreact_types::DocumentId,
        id: NodeId,
        prefix: ResourceSeq,
        region: Option<([i32; 2], [u32; 2])>,
    ) -> Result<CanvasPixels, Error> {
        self.resources.verify_prefix(prefix)?;
        use oxreact_canvas::Bitmap;
        let bitmap = self.resources.canvas(document, id, prefix);
        let bounds = bitmap.map_or([0, 0], Bitmap::size);
        let (origin, size) = region.unwrap_or(([0, 0], bounds));
        let clipped = [0, 1].map(|axis| {
            let start = i64::from(origin[axis]);
            let end = start + i64::from(size[axis]);
            let low = start.max(0);
            let high = end.min(i64::from(bounds[axis]));
            (low as u32, (high - low).max(0) as u32)
        });
        let [(x, width), (y, height)] = clipped;
        let mut rgba = match bitmap.filter(|_| width != 0 && height != 0) {
            Some(Bitmap::Resident(texture)) => {
                readback_region(&self.device, &self.queue, texture, [x, y], [width, height])?
            }
            Some(Bitmap::Spilled(image)) => {
                let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
                for row in y..y + height {
                    let start = (row as usize * bounds[0] as usize + x as usize) * 4;
                    pixels.extend_from_slice(&image.data.data()[start..start + width as usize * 4]);
                }
                pixels
            }
            Some(Bitmap::Blank(_)) => vec![0; width as usize * height as usize * 4],
            None => Vec::new(),
        };
        if [width, height] != size {
            let len = (size[0] as usize)
                .checked_mul(size[1] as usize)
                .and_then(|pixels| pixels.checked_mul(4))
                .ok_or("canvas readback size overflow")?;
            let mut padded = Vec::new();
            padded.try_reserve_exact(len)?;
            padded.resize(len, 0);
            if !rgba.is_empty() {
                let left = (i64::from(x) - i64::from(origin[0])) as usize;
                let top = (i64::from(y) - i64::from(origin[1])) as usize;
                let stride = size[0] as usize * 4;
                for (row, source) in rgba.chunks_exact(width as usize * 4).enumerate() {
                    let offset = (top + row) * stride + left * 4;
                    padded[offset..offset + source.len()].copy_from_slice(source);
                }
            }
            rgba = padded;
        }
        Ok(CanvasPixels { size, rgba })
    }

    /// Drop resources freed by the oldest prefix that can still be presented.
    /// The caller supplies that prefix after retiring earlier frame references.
    pub fn retire_resources(&mut self, oldest_frame: ResourceSeq) -> Result<(), Error> {
        self.resources
            .retire_before(&self.device, oldest_frame, self.in_flight.as_ref())
    }

    /// Render into an sRGB-encoded, premultiplied RGBA8 target.
    pub fn render(&mut self, frame: &CommittedFrame) -> Result<wgpu::Texture, Error> {
        let [width, height] = frame.viewport.device;
        let data = self.prepare(frame)?;
        let overlay = self.prepare_drag_overlay(frame)?;
        let size = [width, height];
        let target = Target::scene(&self.device, size, self.supports_view_formats);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.paint(
            &mut encoder,
            frame,
            &data,
            &[(&target, [0, 0, width, height])],
            wgpu::Color::WHITE,
        )?;
        if let Some((drag_target, origin, area)) = overlay {
            self.composite_drag_overlay(&mut encoder, &target, &drag_target, origin, area);
        }
        self.draw_debug_overlays(&mut encoder, &target, frame)?;
        self.submit_frame(encoder)?;
        Ok(target.texture)
    }

    /// Clear each target and draw the part of the frame at its area into it.
    fn paint(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &CommittedFrame,
        data: &Prepared,
        regions: &[(&Target, PixelRect)],
        clear: wgpu::Color,
    ) -> Result<(), Error> {
        let clear = wgpu::LoadOp::Clear(clear);
        if data.instances.is_empty() {
            for (target, _) in regions {
                drop(target.pass(encoder, clear));
            }
            return Ok(());
        }
        let scale = frame.viewport.scale as f32;
        let mut passes = Passes {
            device: &self.device,
            encoder,
            raster: self.raster.bind(&self.device, data, scale)?,
            effects: &self.effects,
            surfaces: &mut self.surfaces,
            nodes: &frame.frame.property_trees.effects,
            masks: &data.masks,
            extents: &data.extents,
            samples_backdrop: data.extents.iter().any(|extent| extent.backdrop.is_some()),
            size: frame.viewport.device,
            scale,
        };
        for &(target, area) in regions {
            passes.region(target, area, &data.batches, clear);
        }
        Ok(())
    }

    /// Draws the developer overlays over `target`, which the caller then
    /// presents. Nothing is created when none is on.
    fn draw_debug_overlays(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        frame: &CommittedFrame,
    ) -> Result<(), Error> {
        // The tile marks belong to one frame.
        let tiles = std::mem::take(&mut self.debug_tiles);
        let atlas_on = frame
            .debug
            .as_deref()
            .is_some_and(|view| view.mask.contains(DebugOverlays::ATLAS));
        let pages = if atlas_on {
            self.resources.atlas_pages()
        } else {
            self.atlas_view = None;
            Vec::new()
        };
        let panels = atlas::layout(&pages, frame.viewport.device, frame.viewport.scale as f32);
        let lists = debug::lists(frame, &tiles, &panels);
        let overdraw = frame
            .debug
            .as_deref()
            .is_some_and(|view| view.mask.contains(DebugOverlays::OVERDRAW));
        if !overdraw {
            self.overdraw = None;
        }
        if lists.is_empty() && !overdraw && panels.is_empty() {
            return Ok(());
        }
        let size = frame.viewport.device;
        let scale = frame.viewport.scale as f32;
        if !panels.is_empty() {
            let view = self
                .atlas_view
                .get_or_insert_with(|| atlas::AtlasView::new(&self.device));
            let thumbnails = Target::new(&self.device, size);
            drop(thumbnails.pass(encoder, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)));
            view.draw(&self.device, encoder, &thumbnails, size, &pages, &panels);
            self.effects.draw_in(
                &self.device,
                encoder,
                target,
                [&thumbnails.view, &self.placeholder, &self.placeholder],
                Params::overlay(1.0, [0, 0]),
                true,
                None,
            );
        }
        if overdraw {
            let data = self.prepare(frame)?;
            if !data.instances.is_empty() {
                let overdraw = self
                    .overdraw
                    .get_or_insert_with(|| overdraw::Overdraw::new(&self.device, &self.raster));
                let mut raster = self.raster.bind(&self.device, &data, scale)?;
                let heat =
                    overdraw.heat_map(&self.device, encoder, &mut raster, &data.batches, size);
                self.effects.draw_in(
                    &self.device,
                    encoder,
                    target,
                    [&heat.view, &self.placeholder, &self.placeholder],
                    Params::overlay(1.0, [0, 0]),
                    true,
                    None,
                );
            }
        }
        for list in &lists {
            let overlay = Target::new(&self.device, size);
            let data = self.prepare(list)?;
            self.paint(
                encoder,
                list,
                &data,
                &[(&overlay, [0, 0, size[0], size[1]])],
                wgpu::Color::TRANSPARENT,
            )?;
            self.effects.draw_in(
                &self.device,
                encoder,
                target,
                [&overlay.view, &self.placeholder, &self.placeholder],
                Params::overlay(1.0, [0, 0]),
                true,
                None,
            );
        }
        Ok(())
    }

    fn prepare_drag_overlay(
        &mut self,
        frame: &CommittedFrame,
    ) -> Result<Option<(Target, [i32; 2], PixelRect)>, Error> {
        let Some(overlay) = &frame.drag_overlay else {
            self.drag_cache = None;
            return Ok(None);
        };
        let scale = frame.viewport.scale;
        let Some((target, drag_size)) = self.drag_image_target(overlay, scale)? else {
            return Ok(None);
        };
        let origin_css = overlay.origin();
        let origin = [
            (f64::from(origin_css.x) * scale).round() as i32,
            (f64::from(origin_css.y) * scale).round() as i32,
        ];
        let [vw, vh] = frame.viewport.device;
        let x0 = origin[0].clamp(0, vw as i32);
        let y0 = origin[1].clamp(0, vh as i32);
        let x1 = origin[0]
            .saturating_add(drag_size[0] as i32)
            .clamp(0, vw as i32);
        let y1 = origin[1]
            .saturating_add(drag_size[1] as i32)
            .clamp(0, vh as i32);
        if x1 <= x0 || y1 <= y0 {
            return Ok(None);
        }
        let area = [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32];
        Ok(Some((target, origin, area)))
    }

    fn drag_image_target(
        &mut self,
        overlay: &DragOverlay,
        scale: f64,
    ) -> Result<Option<(Target, [u32; 2])>, Error> {
        let width = (f64::from(overlay.image.size.width) * scale).ceil() as u32;
        let height = (f64::from(overlay.image.size.height) * scale).ceil() as u32;
        if width == 0 || height == 0 {
            return Ok(None);
        }
        let max = self.device.limits().max_texture_dimension_2d;
        let size = [width.min(max), height.min(max)];
        let scale_bits = scale.to_bits();
        if let Some(cached) = &self.drag_cache
            && cached.id == overlay.image.id
            && cached.scale_bits == scale_bits
            && cached.size == size
        {
            return Ok(Some((cached.target.clone(), cached.size)));
        }
        let drag_frame = CommittedFrame {
            id: FrameId(0),
            viewport: Viewport {
                css: overlay.image.size,
                device: size,
                scale,
                epoch: 0,
            },
            frame: overlay.image.frame.clone(),
            publication: None,
            drag_overlay: None,
            debug: None,
        };
        let data = self.prepare(&drag_frame)?;
        let target = Target::new(&self.device, size);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.paint(
            &mut encoder,
            &drag_frame,
            &data,
            &[(&target, [0, 0, size[0], size[1]])],
            wgpu::Color::TRANSPARENT,
        )?;
        self.submit_frame(encoder)?;
        self.drag_cache = Some(CachedDragImage {
            id: overlay.image.id,
            scale_bits,
            size,
            target: target.clone(),
        });
        Ok(Some((target, size)))
    }

    fn composite_drag_overlay(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        drag_target: &Target,
        origin: [i32; 2],
        area: PixelRect,
    ) {
        self.effects.draw_in(
            &self.device,
            encoder,
            target,
            [&drag_target.view, &self.placeholder, &self.placeholder],
            Params::overlay(DRAG_IMAGE_ALPHA, origin),
            true,
            Some(area),
        );
    }

    /// Submit a frame once the previous frame's GPU work has finished, so at
    /// most one frame waits behind the one being encoded. Without this limit
    /// an adapter slower than the host's frame loop (WARP runs on the CPU)
    /// queues frame after frame, each holding its effect targets, until the
    /// device runs out of memory. If the wait fails, the previous frame stays
    /// in flight, so the next frame waits for it again.
    fn submit_frame(&mut self, encoder: wgpu::CommandEncoder) -> Result<(), Error> {
        if let Some(previous) = &self.in_flight {
            self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(previous.clone()),
                timeout: Some(self.submission_timeout()),
            })?;
        }
        self.in_flight = Some(self.queue.submit([encoder.finish()]));
        self.surfaces.end_frame();
        Ok(())
    }

    fn validate_frame(&self, frame: &CommittedFrame) -> Result<(), Error> {
        let size = frame.viewport.device;
        let scale = frame.viewport.scale;
        validate_extent(&self.device, size)?;
        if !(scale as f32).is_finite() || (scale as f32) <= 0.0 {
            return Err("invalid device pixel ratio".into());
        }
        self.resources.verify_prefix(frame.frame.resource_updates)
    }

    pub fn tile_stats(&self) -> TileStats {
        self.tile_stats
    }

    /// Update the retained 512-pixel tiles and the assembled scene. Effects that
    /// sample across tile edges use the full scene pass.
    pub fn render_cached(&mut self, frame: &CommittedFrame) -> Result<wgpu::Texture, Error> {
        let viewport = frame.viewport;
        self.validate_frame(frame)?;
        let [width, height] = viewport.device.map(u64::from);
        let cache_bytes = width * height * 8;
        if frame.frame.property_trees.effects.len() != 1
            || cache_bytes > TEXTURE_BUDGET.saturating_sub(self.resources.texture_bytes())
        {
            self.tiles = None;
            self.tile_stats = TileStats::default();
            return self.render(frame);
        }
        let mut cache = self
            .tiles
            .take()
            .filter(|cache| cache.viewport == viewport)
            .unwrap_or_else(|| TileCache::new(&self.device, viewport, self.supports_view_formats));
        let updates = cache.updates(frame);
        self.debug_tiles = if frame
            .debug
            .as_deref()
            .is_some_and(|view| view.mask.contains(DebugOverlays::TILES))
        {
            cache
                .tiles
                .iter()
                .zip(&updates)
                .filter_map(|(tile, update)| match update {
                    Update::Keep => None,
                    Update::Rasterize => Some((tile.area, debug::TileMark::Rasterized)),
                    Update::Shift { .. } => Some((tile.area, debug::TileMark::Shifted)),
                })
                .collect()
        } else {
            Vec::new()
        };
        let regions: Vec<_> = cache
            .tiles
            .iter()
            .zip(&updates)
            .filter(|(_, update)| **update == Update::Rasterize)
            .map(|(tile, _)| (&tile.target, tile.area))
            .collect();
        let mut stats = TileStats {
            rasterized: regions.len(),
            ..TileStats::default()
        };
        if updates.iter().any(|update| *update != Update::Keep) {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            if !regions.is_empty() {
                let data = self.prepare(frame)?;
                self.paint(&mut encoder, frame, &data, &regions, wgpu::Color::WHITE)?;
            }
            // Copies from the old scene complete before any changed tile is
            // composited back into it, including when the scroll shift overlaps.
            for (tile, update) in cache.tiles.iter().zip(&updates) {
                match *update {
                    Update::Keep => stats.reused += 1,
                    Update::Rasterize => {}
                    Update::Shift {
                        source,
                        mut destination,
                    } => {
                        stats.shifted += 1;
                        destination[0] -= tile.area[0];
                        destination[1] -= tile.area[1];
                        tiles::copy(
                            &mut encoder,
                            &cache.scene,
                            source,
                            &tile.target,
                            destination,
                        );
                    }
                }
            }
            for (tile, update) in cache.tiles.iter().zip(updates) {
                if update != Update::Keep {
                    tiles::copy(&mut encoder, &tile.target, [0, 0], &cache.scene, tile.area);
                }
            }
            self.submit_frame(encoder)?;
        } else {
            stats.reused = updates.len();
        }
        cache.previous = Some(frame.clone());
        let cached_scene = cache.scene.clone();
        self.tile_stats = stats;
        self.tiles = Some(cache);
        let drag = self.prepare_drag_overlay(frame)?;
        let debug = frame
            .frame
            .overlay_items
            .as_ref()
            .is_some_and(|items| !items.is_empty())
            || frame.debug.is_some();
        if drag.is_none() && !debug {
            self.debug_tiles.clear();
            return Ok(cached_scene.texture);
        }
        // The retained scene stays free of overlay pixels: draw on a copy.
        let output = Target::scene(&self.device, viewport.device, self.supports_view_formats);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        tiles::copy(
            &mut encoder,
            &cached_scene,
            [0, 0],
            &output,
            [0, 0, viewport.device[0], viewport.device[1]],
        );
        if let Some((drag_target, origin, area)) = drag {
            self.composite_drag_overlay(&mut encoder, &output, &drag_target, origin, area);
        }
        self.draw_debug_overlays(&mut encoder, &output, frame)?;
        self.submit_frame(encoder)?;
        Ok(output.texture)
    }

    fn prepare(&mut self, frame: &CommittedFrame) -> Result<Prepared, Error> {
        self.validate_frame(frame)?;
        let scale = frame.viewport.scale;
        let matrices = world_transforms(&frame.frame.property_trees);
        let paths = Paths::prepare(
            &self.device,
            &self.queue,
            &mut self.canvas,
            &self.placeholder,
            &frame.frame,
            scale,
            &matrices,
        )?;
        Prepared::new(
            &self.device,
            &self.queue,
            &self.resources,
            frame,
            (&paths, matrices),
            &self.placeholder,
            &mut self.warned_3d,
        )
    }

    /// Return top-down RGBA8 with straight alpha and no row padding.
    pub fn render_rgba(&mut self, frame: &CommittedFrame) -> Result<Vec<u8>, Error> {
        let scene = self.render(frame)?;
        self.read_scene_rgba(&scene)
    }

    pub fn render_cached_rgba(&mut self, frame: &CommittedFrame) -> Result<Vec<u8>, Error> {
        let scene = self.render_cached(frame)?;
        self.read_scene_rgba(&scene)
    }

    pub fn read_scene_rgba(&self, scene: &wgpu::Texture) -> Result<Vec<u8>, Error> {
        let mut pixels = readback_rgba(&self.device, &self.queue, scene)?;
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            if alpha != 0 && alpha != 255 {
                for component in &mut pixel[..3] {
                    *component = ((u32::from(*component) * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
        Ok(pixels)
    }
}

#[derive(Clone, Debug)]
struct Target {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl Target {
    fn new(device: &wgpu::Device, size: [u32; 2]) -> Self {
        Self::with_view_formats(device, size, &[])
    }

    fn scene(device: &wgpu::Device, size: [u32; 2], supports_view_formats: bool) -> Self {
        Self::with_view_formats(
            device,
            size,
            crate::scene_view_formats(supports_view_formats),
        )
    }

    fn with_view_formats(
        device: &wgpu::Device,
        [width, height]: [u32; 2],
        view_formats: &[wgpu::TextureFormat],
    ) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("oxreact static render target"),
            size: extent(width, height),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SCENE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats,
        });
        Self {
            view: texture.create_view(&Default::default()),
            texture,
        }
    }

    fn pass<'a>(
        &self,
        encoder: &'a mut wgpu::CommandEncoder,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> wgpu::RenderPass<'a> {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("oxreact static render pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        })
    }
}

pub(super) fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

#[derive(Debug)]
struct Raster {
    layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
}

impl Raster {
    fn shader(device: &wgpu::Device) -> wgpu::ShaderModule {
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oxreact static draw shader"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "{}\n{}",
                    crate::TEXT_COVERAGE_WGSL,
                    include_str!("../../shaders/static.wgsl")
                )
                .into(),
            ),
        })
    }

    fn new(device: &wgpu::Device) -> Self {
        let buffer = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let storage = wgpu::BufferBindingType::Storage { read_only: true };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oxreact static draw bindings"),
            entries: &[
                buffer(
                    0,
                    wgpu::ShaderStages::VERTEX_FRAGMENT,
                    wgpu::BufferBindingType::Uniform,
                ),
                buffer(1, wgpu::ShaderStages::VERTEX_FRAGMENT, storage),
                buffer(2, wgpu::ShaderStages::FRAGMENT, storage),
                buffer(3, wgpu::ShaderStages::VERTEX_FRAGMENT, storage),
                texture_entry(4),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oxreact static draw textures"),
            entries: &[texture_entry(0)],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oxreact static draw layout"),
            bind_group_layouts: &[Some(&layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let shader = Self::shader(device);
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("oxreact static primitive pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("draw"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE_FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("oxreact atlas sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            layout,
            texture_layout,
            pipeline,
            sampler,
        }
    }

    fn bind<'a>(
        &'a self,
        device: &wgpu::Device,
        data: &Prepared,
        scale: f32,
    ) -> Result<BoundRaster<'a>, Error> {
        let upload = |label, contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let storage = |label, contents: &[u8]| {
            if contents.len() > device.limits().max_storage_buffer_binding_size as usize {
                return Err(format!("{label} exceeds the GPU storage binding limit"));
            }
            Ok(upload(label, contents, wgpu::BufferUsages::STORAGE))
        };
        let transforms: Vec<_> = data
            .matrices
            .iter()
            .copied()
            .map(RasterTransform::new)
            .collect();
        let matrices = storage("oxreact transforms", bytemuck::cast_slice(&transforms))?;
        let clips = storage("oxreact clips", bytemuck::cast_slice(&data.clips))?;
        let instances = storage("oxreact instances", bytemuck::cast_slice(&data.instances))?;
        let textures = data
            .textures
            .iter()
            .map(|view| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("oxreact static draw texture"),
                    layout: &self.texture_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(view),
                    }],
                })
            })
            .collect();
        Ok(BoundRaster {
            raster: self,
            scale,
            buffers: [matrices, clips, instances],
            paths: data.textures[1].clone(),
            views: HashMap::new(),
            textures,
        })
    }
}

struct BoundRaster<'a> {
    raster: &'a Raster,
    scale: f32,
    /// Transforms, clips and instances.
    buffers: [wgpu::Buffer; 3],
    paths: wgpu::TextureView,
    /// The draw state of each area of the frame drawn so far.
    views: HashMap<PixelRect, wgpu::BindGroup>,
    textures: Vec<wgpu::BindGroup>,
}

impl BoundRaster<'_> {
    /// Draw `batches` into a pass whose target covers `area` of the frame.
    fn draw<'b>(
        &mut self,
        device: &wgpu::Device,
        pass: &mut wgpu::RenderPass<'_>,
        batches: impl IntoIterator<Item = &'b Batch>,
        area: PixelRect,
    ) {
        self.draw_with(device, &self.raster.pipeline, pass, batches, area);
    }

    fn draw_with<'b>(
        &mut self,
        device: &wgpu::Device,
        pipeline: &wgpu::RenderPipeline,
        pass: &mut wgpu::RenderPass<'_>,
        batches: impl IntoIterator<Item = &'b Batch>,
        area: PixelRect,
    ) {
        let [matrices, clips, instances] = &self.buffers;
        let view = self.views.entry(area).or_insert_with(|| {
            let [x, y, width, height] = area.map(|edge| edge as f32);
            let scale = self.scale;
            let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("oxreact viewport"),
                contents: bytemuck::bytes_of(&[
                    width / scale,
                    height / scale,
                    scale,
                    0.0,
                    x,
                    y,
                    0.0,
                    0.0,
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("oxreact static draw state"),
                layout: &self.raster.layout,
                entries: &[
                    entry(0, uniform.as_entire_binding()),
                    entry(1, matrices.as_entire_binding()),
                    entry(2, clips.as_entire_binding()),
                    entry(3, instances.as_entire_binding()),
                    entry(4, wgpu::BindingResource::TextureView(&self.paths)),
                    entry(5, wgpu::BindingResource::Sampler(&self.raster.sampler)),
                ],
            })
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &*view, &[]);
        for batch in batches {
            if !touches(batch.ink, area) {
                continue;
            }
            let Some([x, y, w, h]) = intersection(batch.scissor, area) else {
                continue;
            };
            pass.set_scissor_rect(x - area[0], y - area[1], w, h);
            pass.set_bind_group(1, &self.textures[batch.texture], &[]);
            pass.draw(0..4, batch.indices.clone());
        }
    }
}

fn touches(ink: Option<PixelRect>, area: PixelRect) -> bool {
    ink.is_some_and(|ink| intersection(ink, area).is_some())
}

struct Passes<'a> {
    device: &'a wgpu::Device,
    encoder: &'a mut wgpu::CommandEncoder,
    raster: BoundRaster<'a>,
    effects: &'a Effects,
    surfaces: &'a mut Surfaces,
    nodes: &'a [EffectNode],
    masks: &'a [Masks],
    extents: &'a [Extent],
    /// Whether any group has a visible backdrop filter.
    samples_backdrop: bool,
    size: [u32; 2],
    scale: f32,
}

impl Passes<'_> {
    /// Draw `area` of the frame into `target`, which has that size.
    fn region(
        &mut self,
        target: &Target,
        area: PixelRect,
        batches: &[Batch],
        clear: wgpu::LoadOp<wgpu::Color>,
    ) {
        let needed = self.sampled_area(EffectId(0), area, batches);
        let output = Surface {
            target: target.clone(),
            area,
        };
        if needed == area {
            self.group(EffectId(0), &output, batches, clear);
            return;
        }
        let wider = self.surfaces.take(self.device, needed, self.size);
        self.group(EffectId(0), &wider, batches, clear);
        output.copy_from(self.encoder, &wider);
        self.surfaces.put(wider);
    }

    /// Clear `target` and draw the content of `group` into it.
    fn group(
        &mut self,
        group: EffectId,
        target: &Surface,
        mut batches: &[Batch],
        clear: wgpu::LoadOp<wgpu::Color>,
    ) {
        let mut load = clear;
        // Runs of the group's own batches, held back so that a child that
        // paints nothing here does not split the pass.
        let mut runs: Vec<&[Batch]> = Vec::new();
        while let Some(first) = batches.first() {
            let child = self.child_of(group, first.effect);
            let count = batches
                .iter()
                .take_while(|batch| self.child_of(group, batch.effect) == child)
                .count();
            let (run, rest) = batches.split_at(count);
            batches = rest;
            match child {
                None => runs.push(run),
                Some(child) if touches(self.extents[child.0 as usize].all(), target.area) => {
                    self.flush(target, &mut runs, &mut load);
                    self.isolated(child, target, run);
                }
                Some(_) => {}
            }
        }
        self.flush(target, &mut runs, &mut load);
    }

    /// Draw the held runs. The first flush of a target also clears it.
    fn flush(
        &mut self,
        target: &Surface,
        runs: &mut Vec<&[Batch]>,
        load: &mut wgpu::LoadOp<wgpu::Color>,
    ) {
        let visible = runs
            .iter()
            .any(|run| run.iter().any(|batch| touches(batch.ink, target.area)));
        if visible || matches!(load, wgpu::LoadOp::Clear(_)) {
            let mut pass = target.target.pass(self.encoder, *load);
            if visible {
                let batches = runs.iter().copied().flatten();
                self.raster
                    .draw(self.device, &mut pass, batches, target.area);
            }
            *load = wgpu::LoadOp::Load;
        }
        runs.clear();
    }

    /// The child group of `parent` that holds `node`, or `None` when `node`
    /// is `parent` itself.
    fn child_of(&self, parent: EffectId, mut node: EffectId) -> Option<EffectId> {
        while node != parent && node != EffectId(0) {
            let ancestor = self.nodes[node.0 as usize].parent;
            if ancestor == parent {
                return Some(node);
            }
            node = ancestor;
        }
        None
    }

    /// The area of `group` to draw so that `area` of it comes out right:
    /// backdrop filters of its children also read the pixels around them.
    fn sampled_area(&self, group: EffectId, area: PixelRect, batches: &[Batch]) -> PixelRect {
        let mut needed = area;
        if !self.samples_backdrop {
            return needed;
        }
        // A later backdrop reads what the earlier ones wrote.
        let mut last = None;
        for batch in batches.iter().rev() {
            let child = self.child_of(group, batch.effect);
            if child == last {
                continue;
            }
            last = child;
            if let Some(child) = child
                && let Some(backdrop) = self.extents[child.0 as usize].backdrop
                && let Some(written) = intersection(backdrop, needed)
            {
                let filters = &self.nodes[child.0 as usize].backdrop;
                needed = union(needed, self.source_area(filters, written));
            }
        }
        needed
    }

    /// The pixels that `filters` read to produce `area`.
    fn source_area(&self, filters: &[Filter], area: PixelRect) -> PixelRect {
        let reach = Filter::total_reach(filters, f64::from(self.scale));
        outset(area, reach, self.size)
    }

    fn filter(
        &mut self,
        source: &Surface,
        filters: &[Filter],
        area: PixelRect,
        backdrop: bool,
    ) -> Option<Surface> {
        Filters {
            effects: self.effects,
            device: self.device,
            encoder: self.encoder,
            surfaces: self.surfaces,
            size: self.size,
            scale: self.scale,
            backdrop,
        }
        .apply(source, filters, area)
    }

    fn compose(
        &mut self,
        target: &Surface,
        inputs: [&Surface; 3],
        params: Params,
        over: bool,
        area: PixelRect,
    ) {
        self.effects.compose(
            self.device,
            self.encoder,
            target,
            inputs,
            params,
            over,
            area,
        );
    }

    /// Rasterize mask instance `index` over `area`.
    fn mask(&mut self, index: u32, area: PixelRect) -> Surface {
        let mask = self.surfaces.take(self.device, area, self.size);
        let batch = Batch {
            indices: index..index + 1,
            effect: EffectId(0),
            texture: 0,
            scissor: area,
            ink: Some(area),
        };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let mut pass = mask.target.pass(self.encoder, clear);
        self.raster
            .draw(self.device, &mut pass, [&batch], mask.area);
        drop(pass);
        mask
    }

    /// Draw group `id` on its own surface and composite it into `parent`.
    /// Every surface covers only the pixels its next reader samples.
    fn isolated(&mut self, id: EffectId, parent: &Surface, batches: &[Batch]) {
        let nodes = self.nodes;
        let effect = &nodes[id.0 as usize];
        let masks = self.masks[id.0 as usize];
        let extent = self.extents[id.0 as usize];
        let inside = |area: Option<PixelRect>| intersection(area?, parent.area);
        if let (Some(index), Some(area)) = (masks.backdrop, inside(extent.backdrop)) {
            let read = self.source_area(&effect.backdrop, area);
            let original = self.surfaces.take(self.device, read, self.size);
            original.copy_from(self.encoder, parent);
            let filtered = self.filter(&original, &effect.backdrop, area, true);
            let mask = self.mask(index, area);
            self.compose(
                parent,
                [filtered.as_ref().unwrap_or(&original), &original, &mask],
                Params::backdrop(effect.opacity),
                false,
                area,
            );
            for surface in filtered.into_iter().chain([original, mask]) {
                self.surfaces.put(surface);
            }
        }
        let Some(area) = inside(extent.content) else {
            return;
        };
        let read = self.source_area(&effect.filters, area);
        let read = self.sampled_area(id, read, batches);
        let group = self.surfaces.take(self.device, read, self.size);
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        self.group(id, &group, batches, clear);
        let filtered = self.filter(&group, &effect.filters, area, false);
        let mask = masks.composite.map(|index| self.mask(index, area));
        let source = filtered.as_ref().unwrap_or(&group);
        let mask_view = mask.as_ref().unwrap_or(source);
        if effect.blend == BlendMode::Normal {
            self.compose(
                parent,
                [source, source, mask_view],
                Params::opacity(effect.opacity).with_mask(mask.is_some()),
                true,
                area,
            );
        } else {
            let backdrop = self.surfaces.take(self.device, area, self.size);
            backdrop.copy_from(self.encoder, parent);
            self.compose(
                parent,
                [source, &backdrop, mask_view],
                Params::blend(effect.blend, effect.opacity).with_mask(mask.is_some()),
                false,
                area,
            );
            self.surfaces.put(backdrop);
        }
        for surface in filtered.into_iter().chain(mask).chain([group]) {
            self.surfaces.put(surface);
        }
    }
}
