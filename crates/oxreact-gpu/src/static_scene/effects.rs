// SPDX-License-Identifier: MIT

use bytemuck::{Pod, Zeroable};
use oxreact_paint::Filter;
use oxreact_types::fragment::BlendMode;
use wgpu::util::DeviceExt;

use super::{
    Target,
    color::{premul, srgb},
    texture_entry,
    tiles::{PixelRect, copy, intersection, outset},
};
use crate::SCENE_FORMAT;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct Params {
    options: [u32; 4],
    values: [f32; 4],
    color: [f32; 4],
    origins: [[i32; 2]; 4],
}

/// Sides of pooled surfaces are multiples of this, so groups of about the
/// same size share one.
const SURFACE_STEP: u32 = 64;
/// Frames a pooled surface may go unused before it is freed.
const SURFACE_FRAMES: u32 = 30;

/// A render target that covers `area` of the frame's device pixels.
#[derive(Debug)]
pub(super) struct Surface {
    pub target: Target,
    pub area: PixelRect,
}

impl Surface {
    fn origin(&self) -> [i32; 2] {
        [self.area[0] as i32, self.area[1] as i32]
    }

    /// Copy the part of `from` that both surfaces cover.
    pub fn copy_from(&self, encoder: &mut wgpu::CommandEncoder, from: &Self) {
        let Some([x, y, w, h]) = intersection(self.area, from.area) else {
            return;
        };
        copy(
            encoder,
            &from.target,
            [x - from.area[0], y - from.area[1]],
            &self.target,
            [x - self.area[0], y - self.area[1], w, h],
        );
    }
}

/// Offscreen surfaces of effect groups, reused within a frame and across
/// frames. A frame's passes run in order, so a surface is free again as soon
/// as the pass that reads it is encoded.
#[derive(Debug, Default)]
pub(super) struct Surfaces {
    free: Vec<(Target, u32)>,
}

impl Surfaces {
    /// A surface covering at least `area` of a frame of `size`. It holds
    /// earlier pixels. It passes the frame's edge on no side, and ends at the
    /// edge wherever `area` does.
    pub fn take(&mut self, device: &wgpu::Device, area: PixelRect, size: [u32; 2]) -> Surface {
        let side = |axis: usize| {
            area[axis + 2]
                .next_multiple_of(SURFACE_STEP)
                .min(size[axis])
        };
        let [w, h] = [side(0), side(1)];
        let area = [area[0].min(size[0] - w), area[1].min(size[1] - h), w, h];
        let known = self
            .free
            .iter()
            .position(|(target, _)| [target.texture.width(), target.texture.height()] == [w, h]);
        let target = match known {
            Some(index) => self.free.swap_remove(index).0,
            None => Target::new(device, [w, h]),
        };
        Surface { target, area }
    }

    pub fn put(&mut self, surface: Surface) {
        self.free.push((surface.target, 0));
    }

    /// Free the surfaces that recent frames did not use.
    pub fn end_frame(&mut self) {
        self.free.retain_mut(|(_, unused)| {
            *unused += 1;
            *unused <= SURFACE_FRAMES
        });
    }
}

impl Params {
    pub fn opacity(amount: f32) -> Self {
        Self {
            values: [amount, 0.0, 0.0, 0.0],
            ..Self::zeroed()
        }
    }

    pub fn blend(mode: BlendMode, amount: f32) -> Self {
        let mode = match mode {
            BlendMode::Normal => 0,
            BlendMode::Multiply => 1,
            BlendMode::Screen => 2,
            BlendMode::Overlay => 3,
            BlendMode::Darken => 4,
            BlendMode::Lighten => 5,
            BlendMode::ColorDodge => 6,
            BlendMode::ColorBurn => 7,
            BlendMode::HardLight => 8,
            BlendMode::SoftLight => 9,
            BlendMode::Difference => 10,
            BlendMode::Exclusion => 11,
            BlendMode::Hue => 12,
            BlendMode::Saturation => 13,
            BlendMode::Color => 14,
            BlendMode::Luminosity => 15,
            BlendMode::PlusLighter => 16,
        };
        Self {
            options: [4, mode, 0, 0],
            ..Self::opacity(amount)
        }
    }

    pub fn backdrop(amount: f32) -> Self {
        Self {
            options: [5, 0, 0, 0],
            ..Self::opacity(amount)
        }
    }

    pub fn with_mask(mut self, enabled: bool) -> Self {
        self.options[3] = enabled as u32;
        self
    }

    pub fn overlay(alpha: f32, origin: [i32; 2]) -> Self {
        Self {
            options: [9, 0, 0, 0],
            values: [alpha, origin[0] as f32, origin[1] as f32, 0.0],
            ..Self::zeroed()
        }
    }
}

#[derive(Debug)]
pub(super) struct Effects {
    bindings: wgpu::BindGroupLayout,
    replace: wgpu::RenderPipeline,
    over: wgpu::RenderPipeline,
}

impl Effects {
    pub fn new(device: &wgpu::Device) -> Self {
        let bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oxreact effect bindings"),
            entries: &[
                texture_entry(0),
                texture_entry(1),
                texture_entry(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Params>() as u64),
                        has_dynamic_offset: false,
                    },
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oxreact effect pipeline layout"),
            bind_group_layouts: &[Some(&bindings)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oxreact effect shader"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "{}\n{}",
                    crate::TEXT_COVERAGE_WGSL,
                    include_str!("../../shaders/effects.wgsl")
                )
                .into(),
            ),
        });
        let pipeline = |label, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vertex"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("draw"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: SCENE_FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            replace: pipeline("oxreact effect replace", None),
            over: pipeline(
                "oxreact effect over",
                Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            ),
            bindings,
        }
    }

    pub fn draw(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        inputs: [&wgpu::TextureView; 3],
        params: Params,
        over: bool,
    ) {
        self.draw_in(device, encoder, target, inputs, params, over, None);
    }

    /// Draw into `area` of the frame, which `target` covers. Pixels of the
    /// target outside `area` keep their value.
    #[allow(clippy::too_many_arguments)]
    pub fn compose(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &Surface,
        inputs: [&Surface; 3],
        mut params: Params,
        over: bool,
        area: PixelRect,
    ) {
        let [source, backdrop, mask] = inputs;
        params.origins = [target, source, backdrop, mask].map(Surface::origin);
        let [x, y, w, h] = area;
        self.draw_in(
            device,
            encoder,
            &target.target,
            inputs.map(|input| &input.target.view),
            params,
            over,
            Some([x - target.area[0], y - target.area[1], w, h]),
        );
    }

    /// Like `draw`, limited to `area` of the target when one is given.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_in(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        inputs: [&wgpu::TextureView; 3],
        params: Params,
        over: bool,
        area: Option<PixelRect>,
    ) {
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("oxreact effect parameters"),
            contents: bytemuck::bytes_of(&params),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("oxreact effect inputs"),
            layout: &self.bindings,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(inputs[0]),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(inputs[1]),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(inputs[2]),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        let mut pass = target.pass(
            encoder,
            if over || area.is_some() {
                wgpu::LoadOp::Load
            } else {
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
            },
        );
        if let Some([x, y, width, height]) = area {
            pass.set_scissor_rect(x, y, width, height);
        }
        pass.set_pipeline(if over { &self.over } else { &self.replace });
        pass.set_bind_group(0, &bind, &[]);
        pass.draw(0..3, 0..1);
    }

    pub fn canvas_text_coverage(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mask: wgpu::Texture,
        paint: oxreact_canvas::TextPaint,
    ) -> wgpu::Texture {
        let mut encoder = device.create_command_encoder(&Default::default());
        let coverage = mask.create_view(&Default::default());
        let target = Target::new(device, [mask.width(), mask.height()]);
        let (params, colors) = match paint {
            oxreact_canvas::TextPaint::Solid(color) => (
                Params {
                    options: [8, 0, 0, 0],
                    color,
                    ..Params::zeroed()
                },
                coverage.clone(),
            ),
            oxreact_canvas::TextPaint::Texture(texture) => (
                Params {
                    options: [8, 1, 0, 0],
                    ..Params::zeroed()
                },
                texture.create_view(&Default::default()),
            ),
        };
        self.draw(
            device,
            &mut encoder,
            &target,
            [&coverage, &colors, &coverage],
            params,
            false,
        );
        queue.submit([encoder.finish()]);
        target.texture
    }

    pub fn canvas_filter(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: wgpu::Texture,
        filters: &[oxreact_types::fragment::Filter],
    ) -> wgpu::Texture {
        let size = [source.width(), source.height()];
        let mut encoder = device.create_command_encoder(&Default::default());
        let view = source.create_view(&Default::default());
        let premultiplied = Target::new(device, size);
        self.draw(
            device,
            &mut encoder,
            &premultiplied,
            [&view; 3],
            Params {
                options: [6, 0, 0, 0],
                ..Params::zeroed()
            },
            false,
        );
        let filters: Vec<_> = filters.iter().copied().map(Filter::from).collect();
        let area = [0, 0, size[0], size[1]];
        let premultiplied = Surface {
            target: premultiplied,
            area,
        };
        let filtered = Filters {
            effects: self,
            device,
            encoder: &mut encoder,
            surfaces: &mut Surfaces::default(),
            size,
            scale: 1.0,
            backdrop: false,
        }
        .apply(&premultiplied, &filters, area)
        .unwrap_or(premultiplied);
        let straight = Target::new(device, size);
        self.draw(
            device,
            &mut encoder,
            &straight,
            [&filtered.target.view; 3],
            Params {
                options: [7, 0, 0, 0],
                ..Params::zeroed()
            },
            false,
        );
        queue.submit([encoder.finish()]);
        straight.texture
    }
}

/// Applies a filter list to one surface.
pub(super) struct Filters<'a> {
    pub effects: &'a Effects,
    pub device: &'a wgpu::Device,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub surfaces: &'a mut Surfaces,
    /// The frame's extent. Filters see nothing outside it.
    pub size: [u32; 2],
    pub scale: f32,
    pub backdrop: bool,
}

impl Filters<'_> {
    /// The result of `filters` in `area`, or `None` when there are none.
    /// `source` must cover `area` and the filters' total reach around it.
    pub fn apply(
        &mut self,
        source: &Surface,
        filters: &[Filter],
        area: PixelRect,
    ) -> Option<Surface> {
        let mut last: Option<Surface> = None;
        for (index, operation) in filters.iter().enumerate() {
            // What the filters after this one still read.
            let rest = Filter::total_reach(&filters[index + 1..], f64::from(self.scale));
            let area = outset(area, rest, self.size);
            let source = last.as_ref().unwrap_or(source);
            let next = match *operation {
                Filter::Blur(sigma) => self.blur(source, sigma, area),
                Filter::DropShadow(shadow) | Filter::TextShadow(shadow) => {
                    let shadow_only = matches!(operation, Filter::TextShadow(_));
                    let sigma = if shadow_only {
                        shadow.blur * 0.5
                    } else {
                        shadow.blur
                    };
                    let offset = Filter::DropShadow(oxreact_paint::Shadow {
                        blur: 0.0,
                        ..shadow
                    });
                    let read = outset(area, offset.reach(f64::from(self.scale)), self.size);
                    let blurred = self.blur(source, sigma, read);
                    let params = Params {
                        options: [3, shadow_only as u32, 0, 0],
                        values: [
                            shadow.offset.x * self.scale,
                            shadow.offset.y * self.scale,
                            0.0,
                            0.0,
                        ],
                        color: premul(srgb(shadow.color)),
                        ..Params::zeroed()
                    };
                    let shadowed = self.pass(params, source, &blurred, area);
                    self.surfaces.put(blurred);
                    shadowed
                }
                _ => {
                    let (kind, value) = match *operation {
                        Filter::Brightness(v) => (1, v.max(0.0)),
                        Filter::Contrast(v) => (2, v.max(0.0)),
                        Filter::Grayscale(v) => (3, v.clamp(0.0, 1.0)),
                        Filter::HueRotate(v) => (4, v),
                        Filter::Invert(v) => (5, v.clamp(0.0, 1.0)),
                        Filter::Opacity(v) => (6, v),
                        Filter::Saturate(v) => (7, v.max(0.0)),
                        Filter::Sepia(v) => (8, v.clamp(0.0, 1.0)),
                        Filter::Blur(_) | Filter::DropShadow(_) | Filter::TextShadow(_) => {
                            unreachable!()
                        }
                    };
                    let params = Params {
                        options: [1, kind, 0, 0],
                        ..Params::opacity(value)
                    };
                    self.pass(params, source, source, area)
                }
            };
            if let Some(used) = last.replace(next) {
                self.surfaces.put(used);
            }
        }
        last
    }

    fn blur(&mut self, source: &Surface, sigma: f32, area: PixelRect) -> Surface {
        if sigma <= 0.0 {
            let same = self.surfaces.take(self.device, area, self.size);
            same.copy_from(self.encoder, source);
            return same;
        }
        let mut params = Params {
            options: [2, 0, self.backdrop as u32, 0],
            ..Params::opacity(sigma * self.scale)
        };
        let reach = Filter::Blur(sigma).reach(f64::from(self.scale));
        let [_, y, _, h] = outset(area, reach, self.size);
        let horizontal = self.pass(params, source, source, [area[0], y, area[2], h]);
        params.options[1] = 1;
        let vertical = self.pass(params, &horizontal, &horizontal, area);
        self.surfaces.put(horizontal);
        vertical
    }

    fn pass(
        &mut self,
        params: Params,
        source: &Surface,
        secondary: &Surface,
        area: PixelRect,
    ) -> Surface {
        let target = self.surfaces.take(self.device, area, self.size);
        self.effects.compose(
            self.device,
            self.encoder,
            &target,
            [source, secondary, secondary],
            params,
            false,
            area,
        );
        target
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{StaticRenderer, readback_rgba};
    use oxreact_canvas::TextPaint;

    #[test]
    fn pooled_surfaces_end_at_the_frame_and_are_reused_until_they_go_stale() {
        if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let renderer = pollster::block_on(StaticRenderer::headless()).unwrap();
        let device = renderer.device();
        let mut surfaces = Surfaces::default();
        let size = [1000, 40];
        let edge = surfaces.take(device, [930, 5, 70, 35], size);
        assert_eq!(edge.area, [872, 0, 128, 40]);
        let first = edge.target.texture.clone();
        surfaces.put(edge);
        surfaces.end_frame();
        let again = surfaces.take(device, [3, 0, 100, 40], size);
        assert_eq!(again.area, [3, 0, 128, 40]);
        assert!(again.target.texture == first);
        surfaces.put(again);
        for _ in 0..=SURFACE_FRAMES {
            surfaces.end_frame();
        }
        assert!(surfaces.free.is_empty());
    }

    #[test]
    fn canvas_text_uses_the_foreground_to_correct_glyph_coverage() {
        if std::env::var("OXREACT_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let renderer = pollster::block_on(StaticRenderer::headless()).unwrap();
        let device = renderer.device();
        let queue = renderer.queue();
        let upload = |rgba: [u8; 8]| {
            let source = Target::new(device, [2, 1]);
            queue.write_texture(
                source.texture.as_image_copy(),
                &rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(8),
                    rows_per_image: None,
                },
                source.texture.size(),
            );
            source.texture
        };
        let mask = upload([255, 255, 255, 128, 255, 255, 255, 128]);
        let black = renderer.effects.canvas_text_coverage(
            device,
            queue,
            mask.clone(),
            TextPaint::Solid([0.0, 0.0, 0.0, 1.0]),
        );
        assert_eq!(
            readback_rgba(device, queue, &black).unwrap(),
            [0, 0, 0, 125].repeat(2)
        );

        let paint = upload([0, 0, 0, 255, 255, 255, 255, 128]);
        let colored =
            renderer
                .effects
                .canvas_text_coverage(device, queue, mask, TextPaint::Texture(paint));
        assert_eq!(
            readback_rgba(device, queue, &colored).unwrap(),
            [0, 0, 0, 125, 255, 255, 255, 72],
        );
    }
}
