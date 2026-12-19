// SPDX-License-Identifier: MIT
//! The atlas overlay: each glyph and image atlas page scaled into a thumbnail
//! in the bottom-right corner, with an occupancy bar under it.

use super::{PixelRect, Target, resources::AtlasPage};
use crate::SCENE_FORMAT;

/// Thumbnail side, gap and bar height, in CSS pixels.
const THUMB: f32 = 128.0;
const GAP: f32 = 8.0;
const BAR: f32 = 6.0;
/// At most this many pages are shown; the rest would not fit anyway.
const MAX_PAGES: usize = 8;

/// Where one page and its occupancy bar go, in device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Panel {
    pub thumb: PixelRect,
    pub bar: PixelRect,
    pub used: f32,
}

/// Lays the pages out right to left along the bottom edge. A page that would
/// run off the left edge is left out.
pub(super) fn layout(pages: &[AtlasPage], size: [u32; 2], scale: f32) -> Vec<Panel> {
    let thumb = (THUMB * scale).round() as u32;
    let gap = (GAP * scale).round() as u32;
    let bar = (BAR * scale).round().max(1.0) as u32;
    let mut panels = Vec::new();
    for (index, page) in pages.iter().take(MAX_PAGES).enumerate() {
        let index = index as u32;
        let right = size[0].saturating_sub(gap + index * (thumb + gap));
        let (Some(left), Some(top)) = (
            right.checked_sub(thumb),
            size[1].checked_sub(gap + bar + gap / 2 + thumb),
        ) else {
            break;
        };
        panels.push(Panel {
            thumb: [left, top, thumb, thumb],
            bar: [left, top + thumb + gap / 2, thumb, bar],
            used: page.used.clamp(0.0, 1.0),
        });
    }
    panels
}

pub(super) struct AtlasView {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl AtlasView {
    pub fn new(device: &wgpu::Device) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oxreact atlas view bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oxreact atlas view layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oxreact debug shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../../shaders/debug.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("oxreact atlas view pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("blit_vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("blit_page"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE_FORMAT,
                    blend: None,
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
            label: Some("oxreact atlas view sampler"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            layout,
            sampler,
        }
    }

    /// Draws every panel's page into `target`, which the caller has cleared
    /// to transparent.
    pub fn draw(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &Target,
        size: [u32; 2],
        pages: &[AtlasPage],
        panels: &[Panel],
    ) {
        let groups: Vec<_> = pages
            .iter()
            .zip(panels)
            .map(|(page, panel)| {
                let [x, y, w, h] = panel.thumb.map(|n| n as f32);
                let clip_x = |x: f32| x / size[0] as f32 * 2.0 - 1.0;
                let clip_y = |y: f32| 1.0 - y / size[1] as f32 * 2.0;
                let uniform: [f32; 8] = [
                    clip_x(x),
                    clip_y(y),
                    clip_x(x + w),
                    clip_y(y + h),
                    f32::from(u8::from(page.coverage)),
                    0.0,
                    0.0,
                    0.0,
                ];
                let buffer = crate::uploads::buffer(
                    device,
                    &wgpu::util::BufferInitDescriptor {
                        label: Some("oxreact atlas view panel"),
                        contents: bytemuck::bytes_of(&uniform),
                        usage: wgpu::BufferUsages::UNIFORM,
                    },
                );
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("oxreact atlas view page"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&page.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                    ],
                })
            })
            .collect();
        let mut pass = target.pass(encoder, wgpu::LoadOp::Load);
        pass.set_pipeline(&self.pipeline);
        for group in &groups {
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..4, 0..1);
        }
    }
}
