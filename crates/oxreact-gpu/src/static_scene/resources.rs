// SPDX-License-Identifier: MIT

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    sync::{Arc, mpsc},
};

use oxreact_canvas::Bitmap as CanvasBitmap;
use vello::peniko::{Blob, ImageAlphaType, ImageData, ImageFormat};

use guillotiere::{AllocId, AtlasAllocator, size2};
use oxreact_types::{
    DocumentId, NodeId,
    render::{
        Bitmap, BitmapFormat, FontInstanceId, ImageKey, ResourceKey, ResourceMessage, ResourceSeq,
        ResourceUpdate,
    },
};
use wgpu::util::StagingBelt;

use super::effects::Effects;
use crate::{Error, extent};

#[derive(Clone, Debug)]
pub(super) struct Placement {
    texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub rect: [u32; 4],
    slot: Option<(usize, AllocId)>,
}

struct Page {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    allocator: AtlasAllocator,
    format: wgpu::TextureFormat,
    side: u32,
}

#[derive(Debug)]
pub(super) struct Resource {
    pub levels: Vec<Placement>,
    pub bearing: [i32; 2],
    pub format: BitmapFormat,
    born: ResourceSeq,
    freed: Option<ResourceSeq>,
}

impl Resource {
    /// Whether any level lives in a shared atlas page rather than its own
    /// texture.
    fn owns_slot(&self) -> bool {
        self.levels.iter().any(|level| level.slot.is_some())
    }
}

struct CanvasVersion {
    born: ResourceSeq,
    freed: Option<ResourceSeq>,
    last_use: Cell<ResourceSeq>,
    bitmap: Option<CanvasBitmap>,
}

impl CanvasVersion {
    fn at(&self, prefix: ResourceSeq) -> Option<&CanvasBitmap> {
        if self.born > prefix || self.freed.is_some_and(|seq| prefix >= seq) {
            return None;
        }
        self.last_use.set(self.last_use.get().max(prefix));
        self.bitmap.as_ref()
    }

    fn resident_bytes(&self) -> u64 {
        match &self.bitmap {
            Some(CanvasBitmap::Resident(texture)) => {
                u64::from(texture.width()) * u64::from(texture.height()) * 4
            }
            _ => 0,
        }
    }
}

/// Size of the staging belt's chunks, and the largest upload that goes through
/// it. A staging belt keeps every chunk it ever grew for the life of the
/// window, and a chunk is as large as the biggest upload it served, so one
/// large image would leave its full size mapped. Larger uploads go through
/// `Queue::write_texture`, whose staging memory wgpu frees after the
/// submission.
const BELT_CHUNK: u64 = 1024 * 1024;

pub(super) struct Resources {
    watermark: ResourceSeq,
    floor: ResourceSeq,
    entries: HashMap<(DocumentId, ResourceKey), Resource>,
    fonts: HashMap<(DocumentId, FontInstanceId), oxreact_canvas::Font>,
    canvases: HashMap<(DocumentId, NodeId), Vec<CanvasVersion>>,
    pub canvas_bytes: u64,
    canvas_budget: u64,
    pub lost_canvases: RefCell<std::collections::BTreeSet<oxreact_types::DocumentNode>>,
    canvas_states: HashMap<(DocumentId, NodeId), oxreact_canvas::Context>,
    pages: Vec<Option<Page>>,
    belt: StagingBelt,
}

/// One atlas page as the atlas overlay shows it.
pub(super) struct AtlasPage {
    pub view: wgpu::TextureView,
    /// An R8 glyph coverage page rather than a colour page.
    pub coverage: bool,
    /// The fraction of the page's area that is allocated.
    pub used: f32,
}

impl Resources {
    pub fn atlas_pages(&self) -> Vec<AtlasPage> {
        self.pages
            .iter()
            .flatten()
            .map(|page| {
                let mut allocated = 0u64;
                page.allocator.for_each_allocated_rectangle(|_, rectangle| {
                    let size = rectangle.size();
                    allocated += size.width.max(0) as u64 * size.height.max(0) as u64;
                });
                AtlasPage {
                    view: page.view.clone(),
                    coverage: page.format == wgpu::TextureFormat::R8Unorm,
                    used: (allocated as f64 / (f64::from(page.side).powi(2))) as f32,
                }
            })
            .collect()
    }

    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            watermark: ResourceSeq(0),
            floor: ResourceSeq(0),
            entries: HashMap::new(),
            fonts: HashMap::new(),
            canvases: HashMap::new(),
            canvas_bytes: 0,
            canvas_budget: super::tiles::TEXTURE_BUDGET,
            lost_canvases: Default::default(),
            canvas_states: HashMap::new(),
            pages: Vec::new(),
            belt: StagingBelt::new(device.clone(), BELT_CHUNK),
        }
    }

    pub fn watermark(&self) -> ResourceSeq {
        self.watermark
    }

    pub fn texture_bytes(&self) -> u64 {
        let atlases: u64 = self
            .pages
            .iter()
            .flatten()
            .map(|page| {
                let bytes = if page.format == wgpu::TextureFormat::R8Unorm {
                    1
                } else {
                    4
                };
                u64::from(page.side).pow(2) * bytes
            })
            .sum();
        atlases
            + self.canvas_bytes
            + self
                .entries
                .values()
                .map(|resource| {
                    let bytes = u64::from(bytes_per_pixel(resource.format));
                    resource
                        .levels
                        .iter()
                        .filter(|level| level.slot.is_none())
                        .map(|level| u64::from(level.rect[2]) * u64::from(level.rect[3]) * bytes)
                        .sum::<u64>()
                })
                .sum::<u64>()
    }

    pub fn verify_prefix(&self, prefix: ResourceSeq) -> Result<(), Error> {
        if prefix < self.floor || prefix > self.watermark {
            return Err(format!(
                "frame resource prefix {} is outside {}..={}",
                prefix.0, self.floor.0, self.watermark.0
            )
            .into());
        }
        Ok(())
    }

    pub fn get(
        &self,
        document: DocumentId,
        key: ResourceKey,
        prefix: ResourceSeq,
    ) -> Result<&Resource, Error> {
        self.entries
            .get(&(document, key))
            .filter(|value| value.born <= prefix && value.freed.is_none_or(|seq| prefix < seq))
            .ok_or_else(|| format!("missing render resource {key:?} at prefix {}", prefix.0).into())
    }

    pub fn canvas(
        &self,
        document: DocumentId,
        id: NodeId,
        prefix: ResourceSeq,
    ) -> Option<&CanvasBitmap> {
        self.canvases
            .get(&(document, id))?
            .iter()
            .rev()
            .find_map(|v| v.at(prefix))
    }

    /// A spilled canvas displayed by the DOM needs a texture only for
    /// this scene. drawImage uses the host image directly instead.
    pub fn canvas_placement(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        document: DocumentId,
        id: NodeId,
        prefix: ResourceSeq,
    ) -> Option<Placement> {
        let bitmap = self.canvas(document, id, prefix)?;
        let [w, h] = bitmap.size();
        let texture = match bitmap {
            CanvasBitmap::Blank(_) => return None,
            CanvasBitmap::Resident(texture) => texture.clone(),
            CanvasBitmap::Spilled(image) => {
                let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
                let texture = texture(device, [w, h], crate::SCENE_FORMAT);
                if pollster::block_on(scope.pop()).is_some() {
                    self.lost_canvases.borrow_mut().insert(document.node(id));
                    return None;
                }
                let upload = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
                queue.write_texture(
                    texture.as_image_copy(),
                    image.data.data(),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(w * 4),
                        rows_per_image: None,
                    },
                    extent(w, h),
                );
                if pollster::block_on(upload.pop()).is_some() {
                    self.lost_canvases.borrow_mut().insert(document.node(id));
                    return None;
                }
                crate::uploads::record(u64::from(w) * u64::from(h) * 4);
                texture
            }
        };
        Some(Placement {
            view: texture.create_view(&Default::default()),
            texture,
            rect: [0, 0, w, h],
            slot: None,
        })
    }

    pub fn drain(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        effects: &Effects,
        canvas: &mut oxreact_canvas::Renderer,
        receiver: &mpsc::Receiver<ResourceMessage>,
    ) -> Result<ResourceSeq, Error> {
        self.apply(device, queue, effects, canvas, receiver.try_iter(), false)
    }

    pub fn apply(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        effects: &Effects,
        canvas: &mut oxreact_canvas::Renderer,
        messages: impl IntoIterator<Item = ResourceMessage>,
        frame_only: bool,
    ) -> Result<ResourceSeq, Error> {
        let mut encoder = None;
        let mut messages = messages.into_iter().peekable();
        let mut following = Vec::new();
        let result = (|| {
            while let Some(message) = messages.next() {
                following.clear();
                // Only the pinned frame can observe this range. Any other
                // update is a barrier: in particular another canvas might
                // sample the intermediate version.
                if frame_only && let ResourceUpdate::SubmitCanvas { id, .. } = &message.update {
                    let mut seq = message.seq;
                    while let Some(next) = messages.next_if(|next| {
                        next.document == message.document && seq.0.checked_add(1) == Some(next.seq.0)
                            && matches!(&next.update, ResourceUpdate::SubmitCanvas { id: target, .. } if target == id)
                    }) {
                        seq = next.seq;
                        if let ResourceUpdate::SubmitCanvas { stream, .. } = next.update {
                            following.push(stream);
                        }
                    }
                }
                self.apply_one(
                    device,
                    queue,
                    effects,
                    canvas,
                    &mut encoder,
                    (message, &following),
                )?;
            }
            Ok::<_, Error>(())
        })();
        self.flush_uploads(queue, &mut encoder);
        result.map(|()| self.watermark)
    }

    fn flush_uploads(&mut self, queue: &wgpu::Queue, encoder: &mut Option<wgpu::CommandEncoder>) {
        if let Some(encoder) = encoder.take() {
            self.belt.finish();
            queue.submit([encoder.finish()]);
            self.belt.recall();
        }
    }

    fn apply_one(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        effects: &Effects,
        canvas: &mut oxreact_canvas::Renderer,
        encoder: &mut Option<wgpu::CommandEncoder>,
        (message, following): (ResourceMessage, &[Arc<[u8]>]),
    ) -> Result<(), Error> {
        let ResourceMessage {
            document,
            seq,
            update,
        } = message;
        if self.watermark.0.checked_add(1) != Some(seq.0) {
            return Err(format!(
                "resource queue gap after {}, received {}",
                self.watermark.0, seq.0
            )
            .into());
        }
        let (key, bitmap, bearing) = match update {
            ResourceUpdate::RetireDocument => {
                for ((owner, _), resource) in &mut self.entries {
                    if *owner == document {
                        resource.freed.get_or_insert(seq);
                    }
                }
                for ((owner, _), versions) in &mut self.canvases {
                    if *owner == document
                        && let Some(latest) = versions.last_mut()
                    {
                        latest.freed.get_or_insert(seq);
                    }
                }
                self.canvas_states
                    .retain(|(owner, _), _| *owner != document);
                self.fonts.retain(|(owner, _), _| *owner != document);
                canvas.retire_document(document);
                self.watermark = seq;
                return Ok(());
            }
            ResourceUpdate::PutFont {
                id,
                bytes,
                index,
                size_bits,
                coords,
            } => {
                if self.fonts.contains_key(&(document, id)) {
                    return Err(format!("duplicate immutable canvas font {id:?}").into());
                }
                let font =
                    oxreact_canvas::Font::new(bytes, index, f32::from_bits(size_bits), coords)?;
                self.fonts.insert((document, id), font);
                self.watermark = seq;
                return Ok(());
            }
            ResourceUpdate::PutGlyph {
                key,
                bitmap,
                bearing,
            } => (ResourceKey::Glyph(key), bitmap, bearing),
            ResourceUpdate::PutImage { key, bitmap } => (ResourceKey::Image(key), bitmap, [0, 0]),
            ResourceUpdate::PutGradient { key, ramp } => (ResourceKey::Gradient(key), ramp, [0, 0]),
            ResourceUpdate::Free {
                key: ResourceKey::Canvas(id),
            } => {
                if let Some(version) = self
                    .canvases
                    .get_mut(&(document, id))
                    .and_then(|items| items.last_mut())
                    && version.freed.is_none()
                {
                    version.freed = Some(seq);
                }
                self.canvas_states.remove(&(document, id));
                canvas.forget(document, oxreact_canvas::Source::Canvas(id));
                self.watermark = seq;
                return Ok(());
            }
            ResourceUpdate::Free { key } => {
                let value = self
                    .entries
                    .get_mut(&(document, key))
                    .filter(|value| value.freed.is_none())
                    .ok_or_else(|| format!("free of missing render resource {key:?}"))?;
                value.freed = Some(seq);
                if let ResourceKey::Image(key) = key
                    && let Ok(id) = u32::try_from(key.0)
                {
                    canvas.forget(document, oxreact_canvas::Source::Decoded(id));
                }
                self.watermark = seq;
                return Ok(());
            }
            ResourceUpdate::ResizeCanvas { id, size } => {
                self.resize_canvas(device, canvas, document, id, size, seq);
                self.watermark = seq;
                return Ok(());
            }
            ResourceUpdate::SubmitCanvas { id, stream } => {
                // Images uploaded earlier in the prefix must reach the GPU
                // before the canvas samples them.
                self.flush_uploads(queue, encoder);
                let seq = ResourceSeq(seq.0 + following.len() as u64);
                let streams =
                    std::iter::once(stream.as_ref()).chain(following.iter().map(AsRef::as_ref));
                self.submit_canvas(device, queue, effects, canvas, (document, id, seq), streams)?;
                self.watermark = seq;
                return Ok(());
            }
        };
        if self.entries.contains_key(&(document, key)) {
            return Err(format!("duplicate immutable render resource {key:?}").into());
        }
        let glyph = matches!(key, ResourceKey::Glyph(_));
        let format = bitmap.format;
        let gradient = matches!(key, ResourceKey::Gradient(_));
        if (!glyph && format != BitmapFormat::Rgba8SrgbPremultiplied)
            || (gradient && bitmap.size[1] != 1)
        {
            return Err(format!("invalid bitmap format or size for {key:?}").into());
        }
        validate_bitmap(device, &bitmap, glyph)?;
        let mut levels = Vec::new();
        if !bitmap.size.contains(&0) {
            let encoder =
                encoder.get_or_insert_with(|| device.create_command_encoder(&Default::default()));
            let max_page = if glyph { 2048 } else { 4096 };
            let mut bitmap = bitmap;
            loop {
                let atlas = glyph || gradient || bitmap.size.iter().all(|&n| n <= 512);
                match self.upload(device, queue, encoder, &bitmap, atlas.then_some(max_page)) {
                    Ok(place) => levels.push(place),
                    Err(err) => {
                        self.release(levels);
                        return Err(err);
                    }
                }
                if glyph || gradient || bitmap.size == [1, 1] {
                    break;
                }
                bitmap = half_size(&bitmap);
            }
        }
        self.entries.insert(
            (document, key),
            Resource {
                levels,
                bearing,
                format,
                born: seq,
                freed: None,
            },
        );
        self.watermark = seq;
        Ok(())
    }

    fn resize_canvas(
        &mut self,
        device: &wgpu::Device,
        canvas: &mut oxreact_canvas::Renderer,
        document: DocumentId,
        id: NodeId,
        size: [u32; 2],
        seq: ResourceSeq,
    ) {
        self.canvas_states
            .insert((document, id), oxreact_canvas::Context::default());
        let target = crate::validate_extent(device, size)
            .is_ok()
            .then_some(CanvasBitmap::Blank(size));
        if target.is_none() && !size.contains(&0) {
            self.lost_canvases.get_mut().insert(document.node(id));
        }
        self.add_canvas_version(canvas, document, id, seq, target);
    }

    fn add_canvas_version(
        &mut self,
        canvas: &mut oxreact_canvas::Renderer,
        document: DocumentId,
        id: NodeId,
        seq: ResourceSeq,
        bitmap: Option<CanvasBitmap>,
    ) {
        canvas.forget(document, oxreact_canvas::Source::Canvas(id));
        let versions = self.canvases.entry((document, id)).or_default();
        if let Some(previous) = versions.last_mut().filter(|v| v.freed.is_none()) {
            previous.freed = Some(seq);
        }
        let version = CanvasVersion {
            bitmap,
            born: seq,
            freed: None,
            last_use: Cell::new(seq),
        };
        self.canvas_bytes += version.resident_bytes();
        versions.push(version);
    }

    // Reclaim a batch at a time so a run of small allocations does not
    // sort the whole cache for each new bitmap. Preserve every version
    // still readable by an older frame, including versions of freed nodes.
    fn spill_canvases(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        canvas: &mut oxreact_canvas::Renderer,
    ) {
        if self.canvas_bytes <= self.canvas_budget {
            return;
        }
        let mut cold: Vec<_> = self
            .canvases
            .iter_mut()
            .flat_map(|(&key, versions)| {
                versions
                    .iter_mut()
                    .filter(|v| v.resident_bytes() > 0)
                    .map(move |v| (key, v))
            })
            .collect();
        cold.sort_unstable_by_key(|(_, v)| (v.last_use.get(), v.born));
        for ((document, id), version) in cold {
            if self.canvas_bytes <= self.canvas_budget - self.canvas_budget / 8 {
                break;
            }
            let Some(CanvasBitmap::Resident(texture)) = &version.bitmap else {
                continue;
            };
            let (width, height) = (texture.width(), texture.height());
            let bytes = version.resident_bytes();
            let pixels = crate::readback_rgba(device, queue, texture);
            canvas.forget(document, oxreact_canvas::Source::Canvas(id));
            version.bitmap = match pixels {
                Ok(rgba) => Some(CanvasBitmap::Spilled(ImageData {
                    data: Blob::new(Arc::new(rgba)),
                    width,
                    height,
                    format: ImageFormat::Rgba8,
                    alpha_type: ImageAlphaType::Alpha,
                })),
                Err(err) => {
                    eprintln!("oxreact-gpu: cannot preserve canvas {id:?}: {err}");
                    self.lost_canvases.get_mut().insert(document.node(id));
                    None
                }
            };
            self.canvas_bytes -= bytes;
        }
    }

    fn submit_canvas<'a>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        effects: &Effects,
        canvas: &mut oxreact_canvas::Renderer,
        owner: (DocumentId, NodeId, ResourceSeq),
        streams: impl Iterator<Item = &'a [u8]>,
    ) -> Result<(), Error> {
        let (document, id, seq) = owner;
        let inputs = CanvasInputs {
            document,
            entries: &self.entries,
            fonts: &self.fonts,
            canvases: &self.canvases,
            prefix: self.watermark,
            device,
            queue,
            effects,
        };
        let Some(bitmap) = inputs.canvas(id) else {
            return Ok(());
        };
        let state = self.canvas_states.entry((document, id)).or_default();
        // wgpu otherwise panics on allocation failure. A failed texture
        // can produce follow-up validation errors before the scope pops.
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = canvas.submit(document, id, state, bitmap, streams, &inputs);
        let invalid = pollster::block_on(validation.pop());
        if let Some(error) = pollster::block_on(oom.pop()) {
            eprintln!("oxreact-gpu: lost canvas {id:?}: {error}");
            canvas.release_vello();
            self.lost_canvases.get_mut().insert(document.node(id));
            self.add_canvas_version(canvas, document, id, seq, None);
        } else if let Some(error) = invalid {
            return Err(error.into());
        } else if let Some(texture) = result? {
            self.add_canvas_version(
                canvas,
                document,
                id,
                seq,
                Some(CanvasBitmap::Resident(texture)),
            );
            self.spill_canvases(device, queue, canvas);
        }
        Ok(())
    }

    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        bitmap: &Bitmap,
        page: Option<u32>,
    ) -> Result<Placement, Error> {
        let format = match bitmap.format {
            BitmapFormat::R8Coverage | BitmapFormat::R8Alpha => wgpu::TextureFormat::R8Unorm,
            BitmapFormat::Rgba8SrgbPremultiplied => crate::SCENE_FORMAT,
        };
        let [width, height] = bitmap.size;
        let limit = device.limits().max_texture_dimension_2d;
        let atlas_side = page
            .map(|side| side.min(limit))
            .filter(|&side| width <= side && height <= side);
        let (texture, placement) = if let Some(side) = atlas_side {
            self.place(device, format, bitmap.size, side)?
        } else {
            let texture = texture(device, bitmap.size, format);
            let view = texture.create_view(&Default::default());
            (
                texture.clone(),
                Placement {
                    texture,
                    view,
                    rect: [0, 0, width, height],
                    slot: None,
                },
            )
        };
        let bytes = width * bytes_per_pixel(bitmap.format);
        let stride = bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let length = u64::from(stride) * u64::from(height);
        if length > device.limits().max_buffer_size {
            self.release([placement]);
            return Err("bitmap exceeds the GPU staging buffer limit".into());
        }
        let [x, y, ..] = placement.rect;
        if !fits_belt(length) {
            // The data is queued ahead of the next submission, which is also
            // where the encoder's own copies run; no placement overlaps another.
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x, y, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                &bitmap.pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bitmap.stride),
                    rows_per_image: Some(height),
                },
                extent(width, height),
            );
            crate::uploads::record(u64::from(bytes) * u64::from(height));
            return Ok(placement);
        }
        let slice = self.belt.allocate(
            wgpu::BufferSize::new(length).expect("non-empty bitmap"),
            wgpu::BufferSize::new(u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)).unwrap(),
        );
        {
            let mut mapped = slice.get_mapped_range_mut()?;
            for row in 0..height as usize {
                let src = row * bitmap.stride as usize;
                let dst = row * stride as usize;
                mapped
                    .slice(dst..dst + bytes as usize)
                    .copy_from_slice(&bitmap.pixels[src..src + bytes as usize]);
            }
        }
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: slice.buffer(),
                layout: wgpu::TexelCopyBufferLayout {
                    offset: slice.offset(),
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(height),
                },
            },
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            extent(width, height),
        );
        crate::uploads::record(u64::from(bytes) * u64::from(height));
        Ok(placement)
    }

    fn place(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        [width, height]: [u32; 2],
        max_side: u32,
    ) -> Result<(wgpu::Texture, Placement), Error> {
        let size = size2(width as i32, height as i32);
        let mut candidates: Vec<(u32, usize)> = self
            .pages
            .iter()
            .enumerate()
            .filter_map(|(index, page)| {
                page.as_ref().and_then(|page| {
                    (page.format == format && page.side >= width && page.side >= height)
                        .then_some((page.side, index))
                })
            })
            .collect();
        candidates.sort_unstable_by_key(|(side, _)| *side);
        for (_, index) in candidates {
            let Some(page) = self.pages[index].as_mut() else {
                continue;
            };
            let Some(allocation) = page.allocator.allocate(size) else {
                continue;
            };
            let origin = allocation.rectangle.min;
            return Ok((
                page.texture.clone(),
                Placement {
                    texture: page.texture.clone(),
                    view: page.view.clone(),
                    rect: [origin.x as u32, origin.y as u32, width, height],
                    slot: Some((index, allocation.id)),
                },
            ));
        }

        let side = page_side(width, height, max_side);
        if side < width || side < height {
            return Err("atlas entry exceeds its page".into());
        }
        let texture = texture(device, [side, side], format);
        let view = texture.create_view(&Default::default());
        let mut allocator = AtlasAllocator::new(size2(side as i32, side as i32));
        let allocation = allocator
            .allocate(size)
            .ok_or("atlas entry exceeds its page")?;
        let origin = allocation.rectangle.min;
        let index = self
            .pages
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.pages.len());
        let page_texture = texture.clone();
        let page_view = view.clone();
        let page = Page {
            texture,
            view,
            allocator,
            format,
            side,
        };
        if index == self.pages.len() {
            self.pages.push(Some(page));
        } else {
            self.pages[index] = Some(page);
        }
        Ok((
            page_texture.clone(),
            Placement {
                texture: page_texture,
                view: page_view,
                rect: [origin.x as u32, origin.y as u32, width, height],
                slot: Some((index, allocation.id)),
            },
        ))
    }

    fn release(&mut self, placements: impl IntoIterator<Item = Placement>) {
        for placement in placements {
            if let Some((page, slot)) = placement.slot
                && let Some(Some(page)) = self.pages.get_mut(page)
            {
                page.allocator.deallocate(slot);
            }
        }
    }

    fn drop_empty_pages(&mut self) {
        for page in &mut self.pages {
            if page.as_ref().is_some_and(|page| page.allocator.is_empty()) {
                *page = None;
            }
        }
    }

    /// Drop the resources freed at or before `watermark`.
    ///
    /// Only an atlas slot can be reused while the GPU still reads it, so the
    /// call waits, and only for `last_submission` (the newest frame, which
    /// every earlier one precedes), when a freed resource owns a slot. A freed
    /// stand-alone texture needs no wait: wgpu keeps it alive until the work
    /// that uses it has finished.
    pub fn retire_before(
        &mut self,
        device: &wgpu::Device,
        watermark: ResourceSeq,
        last_submission: Option<&wgpu::SubmissionIndex>,
    ) -> Result<(), Error> {
        self.verify_prefix(watermark)?;
        let keys: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, value)| value.freed.is_some_and(|seq| seq <= watermark))
            .map(|(key, _)| *key)
            .collect();
        if needs_wait(keys.iter().map(|key| self.entries[key].owns_slot()))
            && let Some(submission) = last_submission
        {
            let info = device.adapter_info();
            crate::wait_for_submission(
                device,
                submission,
                crate::submission_timeout(info.device_type, info.backend),
                "atlas retirement",
            )?;
        }
        for key in keys {
            let resource = self.entries.remove(&key).expect("retired key is present");
            self.release(resource.levels);
        }
        self.canvases.retain(|_, versions| {
            versions.retain(|version| {
                let keep = version.freed.is_none_or(|seq| watermark < seq);
                if !keep {
                    self.canvas_bytes -= version.resident_bytes();
                }
                keep
            });
            !versions.is_empty()
        });
        self.floor = watermark;
        self.drop_empty_pages();
        Ok(())
    }
}

/// Whether an upload of `length` staged bytes goes through the staging belt.
fn fits_belt(length: u64) -> bool {
    length <= BELT_CHUNK
}

/// Whether retiring resources must wait for the GPU, given for each whether
/// it owns an atlas slot.
fn needs_wait(owns_slot: impl IntoIterator<Item = bool>) -> bool {
    owns_slot.into_iter().any(|owns| owns)
}

/// The smallest power-of-two page side that can hold `width`×`height`,
/// never below 1024 or above `max_side`.
fn page_side(width: u32, height: u32, max_side: u32) -> u32 {
    width
        .max(height)
        .max(1024)
        .checked_next_power_of_two()
        .unwrap_or(max_side)
        .min(max_side)
}

struct CanvasInputs<'a> {
    document: DocumentId,
    entries: &'a HashMap<(DocumentId, ResourceKey), Resource>,
    fonts: &'a HashMap<(DocumentId, FontInstanceId), oxreact_canvas::Font>,
    canvases: &'a HashMap<(DocumentId, NodeId), Vec<CanvasVersion>>,
    prefix: ResourceSeq,
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    effects: &'a Effects,
}

impl CanvasInputs<'_> {
    fn canvas(&self, id: NodeId) -> Option<&CanvasBitmap> {
        self.canvases
            .get(&(self.document, id))?
            .iter()
            .rev()
            .find_map(|v| v.at(self.prefix))
    }

    fn live(&self, version: &Resource) -> bool {
        version.born <= self.prefix && version.freed.is_none_or(|seq| self.prefix < seq)
    }
}

impl oxreact_canvas::Inputs for CanvasInputs<'_> {
    fn font(&self, id: FontInstanceId) -> Option<oxreact_canvas::Font> {
        self.fonts.get(&(self.document, id)).cloned()
    }

    fn canvas_bitmap(&self, id: NodeId) -> Option<&CanvasBitmap> {
        self.canvas(id)
    }

    fn image(&self, source: oxreact_canvas::Source) -> Option<oxreact_canvas::Image> {
        let (placed, premultiplied) = match source {
            oxreact_canvas::Source::Canvas(id) => {
                let CanvasBitmap::Resident(texture) = self.canvas(id)? else {
                    return None;
                };
                return Some(oxreact_canvas::Image {
                    texture: texture.clone(),
                    origin: [0, 0],
                    size: [texture.width(), texture.height()],
                    premultiplied: false,
                });
            }
            oxreact_canvas::Source::Decoded(id) => {
                let entry = self
                    .entries
                    .get(&(self.document, ResourceKey::Image(ImageKey(u64::from(id)))))?;
                if !self.live(entry) {
                    return None;
                }
                (entry.levels.first()?, true)
            }
        };
        let [x, y, width, height] = placed.rect;
        Some(oxreact_canvas::Image {
            texture: placed.texture.clone(),
            origin: [x, y],
            size: [width, height],
            premultiplied,
        })
    }

    fn colorize_text(
        &self,
        mask: wgpu::Texture,
        paint: oxreact_canvas::TextPaint,
    ) -> wgpu::Texture {
        self.effects
            .canvas_text_coverage(self.device, self.queue, mask, paint)
    }

    fn filter(
        &self,
        source: wgpu::Texture,
        filters: &[oxreact_types::fragment::Filter],
    ) -> wgpu::Texture {
        self.effects
            .canvas_filter(self.device, self.queue, source, filters)
    }
}

fn bytes_per_pixel(format: BitmapFormat) -> u32 {
    match format {
        BitmapFormat::R8Coverage | BitmapFormat::R8Alpha => 1,
        BitmapFormat::Rgba8SrgbPremultiplied => 4,
    }
}

fn validate_bitmap(device: &wgpu::Device, bitmap: &Bitmap, allow_empty: bool) -> Result<(), Error> {
    let [width, height] = bitmap.size;
    let limit = device.limits().max_texture_dimension_2d;
    if width > limit
        || height > limit
        || (bitmap.size.contains(&0) && !(allow_empty && bitmap.pixels.is_empty()))
    {
        return Err(format!("invalid bitmap dimensions {width}×{height}").into());
    }
    if bitmap.size.contains(&0) {
        return Ok(());
    }
    let row = width * bytes_per_pixel(bitmap.format);
    let required = u64::from(height - 1) * u64::from(bitmap.stride) + u64::from(row);
    if bitmap.stride < row || (bitmap.pixels.len() as u64) < required {
        return Err("bitmap stride or storage is too short".into());
    }
    Ok(())
}

pub(super) fn texture(
    device: &wgpu::Device,
    [w, h]: [u32; 2],
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("oxreact resource texture"),
        size: extent(w, h),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn half_size(bitmap: &Bitmap) -> Bitmap {
    let [width, height] = bitmap.size;
    let [w, h] = [(width / 2).max(1), (height / 2).max(1)];
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u32; 4];
            let mut count = 0;
            for sy in y * height / h..(y + 1) * height / h {
                for sx in x * width / w..(x + 1) * width / w {
                    let at = sy as usize * bitmap.stride as usize + sx as usize * 4;
                    for (sum, value) in sum.iter_mut().zip(&bitmap.pixels[at..at + 4]) {
                        *sum += u32::from(*value);
                    }
                    count += 1;
                }
            }
            pixels.extend(sum.map(|value| ((value + count / 2) / count) as u8));
        }
    }
    Bitmap {
        size: [w, h],
        stride: w * 4,
        format: bitmap.format,
        pixels: pixels.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StaticRenderer;
    use std::sync::Arc;

    fn shaped_draw(mode: u32, x: f64) -> Arc<[u8]> {
        let mut stream = Vec::from(b"JCV1");
        stream.extend(60u32.to_le_bytes());
        stream.extend(1u32.to_le_bytes());
        stream.extend([24u8, 0, 0, 0]);
        stream.extend(40u32.to_le_bytes());
        stream.extend(mode.to_le_bytes());
        stream.extend(1u32.to_le_bytes());
        stream.extend(1u64.to_le_bytes());
        stream.extend(1u32.to_le_bytes());
        stream.extend(36u32.to_le_bytes()); // 'A' in Liberation Mono.
        stream.extend(x.to_le_bytes());
        stream.extend(32.0f64.to_le_bytes());
        stream.into()
    }

    #[test]
    fn upload_scope_counts_real_buffer_staged_and_direct_payloads_without_row_padding() {
        if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let renderer = pollster::block_on(StaticRenderer::headless()).unwrap();
        let device = renderer.device();
        let queue = renderer.queue();
        let mut resources = Resources::new(device);
        let mut encoder = Some(device.create_command_encoder(&Default::default()));
        let scope = crate::UploadScope::begin();
        let _buffer = crate::uploads::buffer(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: None,
                contents: &[7; 13],
                usage: wgpu::BufferUsages::VERTEX,
            },
        );
        // Padded source rows. The second bitmap exceeds the 1 MiB belt.
        for (width, height, format) in [
            (3, 2, BitmapFormat::R8Coverage),
            (513, 512, BitmapFormat::Rgba8SrgbPremultiplied),
        ] {
            let stride = width * bytes_per_pixel(format) + 4;
            let bitmap = Bitmap {
                size: [width, height],
                stride,
                format,
                pixels: vec![128; (stride * height) as usize].into(),
            };
            resources
                .upload(device, queue, encoder.as_mut().unwrap(), &bitmap, None)
                .unwrap();
        }
        resources.flush_uploads(queue, &mut encoder);
        assert_eq!(
            scope.finish(),
            crate::UploadStats {
                count: 3,
                bytes: 13 + 6 + 513 * 512 * 4
            }
        );
        assert_eq!(
            crate::UploadScope::begin().finish(),
            crate::UploadStats::default()
        );
    }

    #[test]
    fn only_uploads_that_fit_one_chunk_use_the_staging_belt() {
        assert!(fits_belt(1));
        assert!(fits_belt(BELT_CHUNK));
        assert!(!fits_belt(BELT_CHUNK + 1));
    }

    #[test]
    fn retiring_waits_only_when_a_freed_resource_owns_an_atlas_slot() {
        assert!(!needs_wait([]));
        assert!(!needs_wait([false, false]));
        assert!(needs_wait([false, true]));
    }

    #[test]
    fn page_sides_start_at_1024_and_stay_within_the_maximum() {
        assert_eq!(page_side(1, 1, 4096), 1024);
        assert_eq!(page_side(512, 512, 4096), 1024);
        assert_eq!(page_side(1024, 1024, 4096), 1024);
        assert_eq!(page_side(1025, 1, 4096), 2048);
        assert_eq!(page_side(2048, 2048, 2048), 2048);
        assert_eq!(page_side(3000, 1, 2048), 2048);
    }

    #[test]
    fn atlas_pages_start_at_1024_and_drop_empty_pages() {
        if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut gpu = pollster::block_on(StaticRenderer::headless()).unwrap();
        let (sender, receiver) = oxreact_types::render::resource_channel();
        let key = ImageKey(91);
        let side = 512;
        sender
            .send(ResourceUpdate::PutImage {
                key,
                bitmap: Bitmap {
                    size: [side, side],
                    stride: side * 4,
                    format: BitmapFormat::Rgba8SrgbPremultiplied,
                    pixels: vec![0u8; (side * side * 4) as usize].into(),
                },
            })
            .unwrap();
        gpu.drain_resources(&receiver).unwrap();
        assert_eq!(gpu.resources.texture_bytes(), 4 * 1024 * 1024);
        assert!(
            gpu.resources
                .pages
                .iter()
                .flatten()
                .all(|page| page.side == 1024)
        );

        sender
            .send(ResourceUpdate::Free {
                key: ResourceKey::Image(key),
            })
            .unwrap();
        let prefix = gpu.drain_resources(&receiver).unwrap();
        gpu.retire_resources(prefix).unwrap();
        assert_eq!(gpu.resources.texture_bytes(), 0);
        assert!(gpu.resources.pages.iter().all(Option::is_none));
    }

    #[test]
    fn canvas_fills_and_strokes_glyphs_from_a_published_font() {
        if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut gpu = pollster::block_on(StaticRenderer::headless()).unwrap();
        let canvas = NodeId::new(1, 0).unwrap();
        let (sender, updates) = oxreact_types::render::resource_channel();
        sender
            .send(ResourceUpdate::PutFont {
                id: FontInstanceId(1),
                bytes: Arc::from(include_bytes!(
                    "../../../../tests/reftests/cases/r1/_assets/fonts/LiberationMono-Regular.ttf"
                ).as_slice()),
                index: 0,
                size_bits: 36.0f32.to_bits(),
                coords: Arc::new([]),
            })
            .unwrap();
        let render = |gpu: &mut StaticRenderer, mode, x| {
            sender
                .send(ResourceUpdate::ResizeCanvas {
                    id: canvas,
                    size: [40, 40],
                })
                .unwrap();
            let prefix = sender
                .send(ResourceUpdate::SubmitCanvas {
                    id: canvas,
                    stream: shaped_draw(mode, x),
                })
                .unwrap();
            assert_eq!(gpu.drain_resources(&updates).unwrap(), prefix);
            gpu.read_canvas(canvas, prefix, None).unwrap().rgba
        };
        let fill = render(&mut gpu, 0, 8.0);
        let stroke = render(&mut gpu, 1, 8.0);
        // Chromium changes horizontal glyph coverage at each half-way
        // point between quarter-pixel phases, for both fill and stroke.
        for (mode, original) in [(0, &fill), (1, &stroke)] {
            assert!(render(&mut gpu, mode, 8.109375) == *original);
            let shifted = render(&mut gpu, mode, 8.125);
            assert!(shifted != *original);
            assert!(render(&mut gpu, mode, 8.25) == shifted);
        }
        let interior = |pixels: &[u8]| {
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] == 255)
                .count()
        };
        let edges = |pixels: &[u8]| {
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| (1..255).contains(&p[3]))
                .count()
        };
        assert!(edges(&fill) > 20 && edges(&stroke) > 20);
        assert!(interior(&fill) > interior(&stroke) + 20);
    }
    fn canvas_command(op: u8, payload: Vec<u8>) -> Arc<[u8]> {
        let mut stream = Vec::from(b"JCV1");
        let padded = payload.len().next_multiple_of(8);
        stream.extend((20 + padded as u32).to_le_bytes());
        stream.extend(1u32.to_le_bytes());
        stream.extend([op, 0, 0, 0]);
        stream.extend((payload.len() as u32).to_le_bytes());
        stream.extend(payload);
        stream.resize(20 + padded, 0);
        stream.into()
    }

    #[test]
    fn spilled_versions_preserve_pixels_for_readback_sampling_and_incremental_draws() {
        if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut gpu = pollster::block_on(StaticRenderer::headless()).unwrap();
        gpu.resources.canvas_budget = 12;
        let (sender, updates) = oxreact_types::render::resource_channel();
        let source = NodeId::from_raw(1);
        let copy = NodeId::from_raw(2);
        let pixel = |id, x, color: [u8; 4]| {
            let mut payload: Vec<_> = [x, 0, 1, 1u32]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            payload.extend(color);
            ResourceUpdate::SubmitCanvas {
                id,
                stream: canvas_command(25, payload),
            }
        };
        for id in [source, copy] {
            sender
                .send(ResourceUpdate::ResizeCanvas { id, size: [2, 1] })
                .unwrap();
        }
        gpu.drain_resources(&updates).unwrap();
        assert_eq!(gpu.resources.canvas_bytes, 0);
        let red = [240, 20, 30, 255];
        let blue = [10, 20, 250, 255];
        let first = sender.send(pixel(source, 0, red)).unwrap();
        sender.send(pixel(copy, 1, blue)).unwrap();
        gpu.drain_resources(&updates).unwrap();
        assert_eq!(gpu.resources.canvas_bytes, 8);
        assert!(matches!(
            gpu.resources.canvas(DocumentId::ROOT, source, first),
            Some(CanvasBitmap::Spilled(_))
        ));
        let full = [0., 0., 2., 1.];
        let mut payload = 1u32.to_le_bytes().to_vec();
        payload.extend(source.raw().to_le_bytes());
        payload.extend(full.into_iter().chain(full).flat_map(f64::to_le_bytes));
        let copied = sender
            .send(ResourceUpdate::SubmitCanvas {
                id: copy,
                stream: canvas_command(23, payload),
            })
            .unwrap();
        let updated = sender.send(pixel(source, 1, blue)).unwrap();
        gpu.drain_resources(&updates).unwrap();
        let expected = [red, blue].concat();
        assert_eq!(gpu.read_canvas(copy, copied, None).unwrap().rgba, expected);
        assert_eq!(
            gpu.read_canvas(source, updated, None).unwrap().rgba,
            expected
        );
        assert_eq!(
            gpu.read_canvas(source, first, Some(([-1, 0], [2, 1])))
                .unwrap()
                .rgba,
            [[0; 4], red].concat()
        );
        let restored = gpu
            .resources
            .canvas_placement(gpu.device(), gpu.queue(), DocumentId::ROOT, copy, copied)
            .unwrap();
        assert_eq!(
            crate::readback_rgba(gpu.device(), gpu.queue(), &restored.texture).unwrap(),
            expected
        );
        sender
            .send(ResourceUpdate::Free {
                key: ResourceKey::Canvas(source),
            })
            .unwrap();
        let last = sender
            .send(ResourceUpdate::Free {
                key: ResourceKey::Canvas(copy),
            })
            .unwrap();
        gpu.drain_resources(&updates).unwrap();
        gpu.retire_resources(last).unwrap();
        assert_eq!(gpu.resources.canvas_bytes, 0);
        assert!(gpu.resources.canvases.is_empty());
    }
}
