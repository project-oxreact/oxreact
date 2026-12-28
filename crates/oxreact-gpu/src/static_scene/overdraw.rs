// SPDX-License-Identifier: MIT
//! The overdraw overlay: every draw of the frame is counted per pixel in an
//! 8-bit target, then mapped to a heat map that is composited over the scene.

use super::{Raster, Target, instances::Batch};
use crate::{SCENE_FORMAT, extent};

pub(super) struct Overdraw {
    count: wgpu::RenderPipeline,
    resolve: wgpu::RenderPipeline,
    resolve_layout: wgpu::BindGroupLayout,
}

const COUNT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

impl Overdraw {
    pub fn new(device: &wgpu::Device, raster: &Raster) -> Self {
        let static_shader = Raster::shader(device);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("oxreact overdraw count layout"),
            bind_group_layouts: &[Some(&raster.layout), Some(&raster.texture_layout)],
            immediate_size: 0,
        });
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let count = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("oxreact overdraw count pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &static_shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &static_shader,
                entry_point: Some("fs_overdraw"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COUNT_FORMAT,
                    blend: Some(wgpu::BlendState {
                        color: add,
                        alpha: add,
                    }),
                    write_mask: wgpu::ColorWrites::RED,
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
        let resolve_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("oxreact overdraw resolve bindings"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("oxreact debug shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../../shaders/debug.wgsl").into()),
        });
        let resolve_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("oxreact overdraw resolve layout"),
                bind_group_layouts: &[Some(&resolve_layout)],
                immediate_size: 0,
            });
        let resolve = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("oxreact overdraw resolve pipeline"),
            layout: Some(&resolve_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("heat"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            count,
            resolve,
            resolve_layout,
        }
    }

    /// Counts every batch of the frame into a fresh target and returns the
    /// heat map as a premultiplied overlay the size of the frame.
    pub fn heat_map(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        raster: &mut super::BoundRaster<'_>,
        batches: &[Batch],
        size: [u32; 2],
    ) -> Target {
        let counts = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("oxreact overdraw counts"),
            size: extent(size[0], size[1]),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COUNT_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let counts_view = counts.create_view(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("oxreact overdraw count pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &counts_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            raster.draw_with(
                device,
                &self.count,
                &mut pass,
                batches,
                [0, 0, size[0], size[1]],
            );
        }
        let heat = Target::new(device, size);
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("oxreact overdraw resolve"),
            layout: &self.resolve_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&counts_view),
            }],
        });
        let mut pass = heat.pass(encoder, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
        pass.set_pipeline(&self.resolve);
        pass.set_bind_group(0, &bindings, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        heat
    }
}
