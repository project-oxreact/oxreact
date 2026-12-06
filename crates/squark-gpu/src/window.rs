// SPDX-License-Identifier: MIT

use std::sync::{Arc, Mutex, OnceLock, RwLock};

use squark_paint::{CommittedFrame, display_items::Frame};
use wgpu::CurrentSurfaceTexture as Current;

use crate::{
    AdapterPreference, Error, Renderer, StaticRenderer, native_instance, select_adapter,
    validate_extent,
};

#[derive(Debug)]
pub struct WindowRenderer {
    presenter: SurfacePresenter,
    renderer: Renderer,
    scene: wgpu::TextureView,
}

impl WindowRenderer {
    pub async fn new(
        window: impl Into<wgpu::SurfaceTarget<'static>>,
        frame: &Frame,
        scene_size: [u32; 2],
    ) -> Result<Self, Error> {
        Self::with_surface(WindowSurface::new(window)?, frame, scene_size).await
    }

    pub async fn with_surface(
        WindowSurface { instance, surface }: WindowSurface,
        frame: &Frame,
        scene_size: [u32; 2],
    ) -> Result<Self, Error> {
        let adapter = Renderer::adapter(&instance, Some(&surface)).await?;
        let renderer = Renderer::new(&adapter).await?;
        let presenter = SurfacePresenter::new(surface, &adapter, &renderer.device, scene_size)?;
        let scene = presenter.view(&renderer.render_scene(frame, scene_size));
        Ok(Self {
            presenter,
            renderer,
            scene,
        })
    }

    pub fn adapter_name(&self) -> &str {
        self.renderer.adapter_name()
    }

    /// Return true when a frame was submitted to the surface.
    pub fn present(
        &mut self,
        size: [u32; 2],
        before_present: impl FnOnce(),
    ) -> Result<bool, Error> {
        self.presenter.present(
            &self.renderer.device,
            &self.renderer.queue,
            size,
            &self.scene,
            before_present,
        )
    }
}

/// A window's surface and the instance that owns it.
///
/// Create it where the window system allows. macOS hands out a window's
/// native handle only on the main thread, so a host makes the surface there
/// and moves it to its render thread; elsewhere the render thread can make
/// it, off the startup path.
#[derive(Debug)]
pub struct WindowSurface {
    instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
}

impl WindowSurface {
    pub fn new(window: impl Into<wgpu::SurfaceTarget<'static>>) -> Result<Self, Error> {
        let _span = crate::StartupSpan::new("instance-and-surface");
        let instance = native_instance();
        let surface = instance.create_surface(window)?;
        Ok(Self { instance, surface })
    }
}

/// The instance and device shared by the windows of one application. The first
/// render thread selects the adapter against its surface after the initial tick.
#[derive(Debug)]
pub struct WindowGraphics {
    preference: AdapterPreference,
    instance: OnceLock<wgpu::Instance>,
    device: Mutex<Option<WindowDevice>>,
    submissions: Arc<RwLock<()>>,
}

#[derive(Clone, Debug)]
struct WindowDevice {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

impl WindowDevice {
    fn scene(&self) -> StaticRenderer {
        StaticRenderer::with_device(&self.adapter, self.device.clone(), self.queue.clone())
    }
}

impl WindowGraphics {
    pub fn new(preference: AdapterPreference) -> Self {
        Self {
            preference,
            instance: OnceLock::new(),
            device: Mutex::default(),
            submissions: Arc::default(),
        }
    }

    pub fn surface(
        &self,
        window: impl Into<wgpu::SurfaceTarget<'static>>,
    ) -> Result<WindowSurface, Error> {
        let _span = crate::StartupSpan::new("instance-and-surface");
        let instance = self.instance.get_or_init(native_instance);
        let surface = instance.create_surface(window)?;
        Ok(WindowSurface {
            instance: instance.clone(),
            surface,
        })
    }

    fn device(
        &self,
        surface: Option<&wgpu::Surface<'_>>,
        on_device_lost: impl Fn(String) + Send + 'static,
    ) -> Result<WindowDevice, Error> {
        let mut shared = self.device.lock().unwrap();
        if let Some(device) = shared.as_ref() {
            return Ok(device.clone());
        }
        let instance = self.instance.get_or_init(native_instance);
        let adapter_start = crate::StartupSpan::new("adapter");
        let adapter = pollster::block_on(select_adapter(instance, surface, self.preference))?;
        drop(adapter_start);
        let _span = crate::StartupSpan::new("device");
        let (device, queue) = pollster::block_on(crate::connect(&adapter))?;
        device.set_device_lost_callback(move |reason, message| {
            if reason == wgpu::DeviceLostReason::Unknown {
                on_device_lost(message);
            }
        });
        let device = WindowDevice {
            adapter,
            device,
            queue,
        };
        *shared = Some(device.clone());
        Ok(device)
    }

    pub fn renderer(
        &self,
        surface: WindowSurface,
        size: [u32; 2],
        on_device_lost: impl Fn(String) + Send + 'static,
    ) -> Result<SharedWindowRenderer, Error> {
        if self.instance.get() != Some(&surface.instance) {
            return Err("window surface belongs to another graphics instance".into());
        }
        let device = self.device(Some(&surface.surface), on_device_lost)?;
        if !device.adapter.is_surface_supported(&surface.surface) {
            return Err("the app's graphics adapter cannot present to this window".into());
        }
        let _submitting = self.submissions.read().unwrap();
        let renderer = device.scene();
        Ok(SharedWindowRenderer {
            window: StaticWindowRenderer::with_renderer(
                surface.surface,
                &device.adapter,
                size,
                renderer,
            )?,
            submissions: self.submissions.clone(),
        })
    }
}

/// Independent scene resources and surface on the app's shared queue.
#[derive(Debug)]
pub struct SharedWindowRenderer {
    window: StaticWindowRenderer,
    submissions: Arc<RwLock<()>>,
}

impl SharedWindowRenderer {
    pub fn with_scene<T>(&mut self, work: impl FnOnce(&mut StaticRenderer) -> T) -> T {
        let _submitting = self.submissions.read().unwrap();
        work(self.window.renderer_mut())
    }

    pub fn render(&mut self, frame: &CommittedFrame) -> Result<(), Error> {
        let _submitting = self.submissions.read().unwrap();
        self.window.render(frame)
    }

    pub fn present(
        &mut self,
        size: [u32; 2],
        before_present: impl FnOnce(),
    ) -> Result<bool, Error> {
        // wgpu waits for an empty device queue when it configures a surface.
        // A submission from another render thread during that wait can fail validation.
        if self.window.presenter.needs_configuration(size)
            && !size.contains(&0)
            && self.window.scene.is_some()
        {
            let _exclusive = self.submissions.write().unwrap();
            self.window
                .presenter
                .configure(self.window.renderer.device(), size)?;
        }
        let _submitting = self.submissions.read().unwrap();
        self.window.present(size, before_present)
    }
}

#[derive(Debug)]
pub struct StaticWindowRenderer {
    presenter: SurfacePresenter,
    renderer: StaticRenderer,
    scene: Option<wgpu::TextureView>,
}

impl StaticWindowRenderer {
    pub async fn new(
        WindowSurface { instance, surface }: WindowSurface,
        size: [u32; 2],
        preference: AdapterPreference,
    ) -> Result<Self, Error> {
        let adapter_start = crate::StartupSpan::new("adapter");
        let adapter = select_adapter(&instance, Some(&surface), preference).await?;
        drop(adapter_start);
        let renderer = StaticRenderer::new(&adapter).await?;
        Self::with_renderer(surface, &adapter, size, renderer)
    }

    fn with_renderer(
        surface: wgpu::Surface<'static>,
        adapter: &wgpu::Adapter,
        size: [u32; 2],
        renderer: StaticRenderer,
    ) -> Result<Self, Error> {
        let _presenter = crate::StartupSpan::new("surface-pipeline");
        let presenter = SurfacePresenter::new(surface, adapter, renderer.device(), size)?;
        Ok(Self {
            presenter,
            renderer,
            scene: None,
        })
    }

    pub fn renderer_mut(&mut self) -> &mut StaticRenderer {
        &mut self.renderer
    }

    pub fn render(&mut self, frame: &CommittedFrame) -> Result<(), Error> {
        let scene = self.renderer.render_cached(frame)?;
        self.scene = Some(self.presenter.view(&scene));
        Ok(())
    }

    pub fn present(
        &mut self,
        size: [u32; 2],
        before_present: impl FnOnce(),
    ) -> Result<bool, Error> {
        let Some(scene) = &self.scene else {
            return Ok(false);
        };
        self.presenter.present(
            self.renderer.device(),
            self.renderer.queue(),
            size,
            scene,
            before_present,
        )
    }
}

#[derive(Debug)]
struct SurfacePresenter {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    blitter: wgpu::util::TextureBlitter,
    needs_configure: bool,
}

impl SurfacePresenter {
    fn new(
        surface: wgpu::Surface<'static>,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        [width, height]: [u32; 2],
    ) -> Result<Self, Error> {
        let mut config = surface
            .get_default_config(adapter, width.max(1), height.max(1))
            .ok_or("surface has no default format")?;
        let capabilities = surface.get_capabilities(adapter);
        if let Some(format) = capabilities.formats.iter().find(|format| {
            matches!(
                format,
                wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
            )
        }) {
            config.format = *format;
        }
        if config.format.is_srgb() && !crate::adapter_supports_view_formats(adapter) {
            return Err(
                "surface only offers sRGB formats, which require DownlevelFlags::VIEW_FORMATS"
                    .into(),
            );
        }
        config.present_mode = wgpu::PresentMode::Fifo;
        let blitter = wgpu::util::TextureBlitterBuilder::new(device, config.format)
            .sample_type(wgpu::FilterMode::Linear)
            .build();
        Ok(Self {
            surface,
            config,
            blitter,
            needs_configure: true,
        })
    }

    fn view(&self, scene: &wgpu::Texture) -> wgpu::TextureView {
        // If the surface encodes on write, sample through a decoding view.
        scene.create_view(&wgpu::TextureViewDescriptor {
            format: self
                .config
                .format
                .is_srgb()
                .then_some(wgpu::TextureFormat::Rgba8UnormSrgb),
            usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
            ..Default::default()
        })
    }

    fn needs_configuration(&self, size: [u32; 2]) -> bool {
        self.needs_configure || [self.config.width, self.config.height] != size
    }

    fn configure(&mut self, device: &wgpu::Device, size: [u32; 2]) -> Result<(), Error> {
        validate_extent(device, size)?;
        [self.config.width, self.config.height] = size;
        self.surface.configure(device, &self.config);
        self.needs_configure = false;
        Ok(())
    }

    fn present(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        [width, height]: [u32; 2],
        scene: &wgpu::TextureView,
        before_present: impl FnOnce(),
    ) -> Result<bool, Error> {
        if width == 0 || height == 0 {
            return Ok(false);
        }
        if self.needs_configuration([width, height]) {
            self.configure(device, [width, height])?;
        }

        let output = match self.surface.get_current_texture() {
            Current::Success(output) => output,
            Current::Suboptimal(output) => {
                self.needs_configure = true;
                output
            }
            Current::Timeout | Current::Occluded => return Ok(false),
            Current::Outdated | Current::Lost => {
                self.needs_configure = true;
                return Ok(false);
            }
            Current::Validation => {
                return Err("surface acquisition failed validation".into());
            }
        };
        let target = output.texture.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        self.blitter.copy(device, &mut encoder, scene, &target);
        queue.submit([encoder.finish()]);
        before_present();
        queue.present(output);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use squark_types::{
        NodeId,
        render::{ResourceMessage, ResourceSeq, ResourceUpdate},
    };

    #[test]
    fn windows_share_a_device_but_own_their_canvas_versions() {
        if std::env::var("SQUARK_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let graphics = WindowGraphics::new(AdapterPreference::Auto);
        let left = graphics.device(None, |_| {}).unwrap();
        let right = graphics.device(None, |_| {}).unwrap();
        assert_eq!(left.device, right.device);
        assert_eq!(left.queue, right.queue);

        let mut left = left.scene();
        let mut right = right.scene();
        let id = NodeId::new(1, 0).unwrap();
        let resize = |scene: &mut StaticRenderer, seq, size| {
            scene
                .apply_resources([ResourceMessage {
                    document: squark_types::DocumentId::ROOT,
                    seq: ResourceSeq(seq),
                    update: ResourceUpdate::ResizeCanvas { id, size },
                }])
                .unwrap();
        };
        resize(&mut left, 1, [3, 2]);
        resize(&mut right, 1, [2, 4]);
        resize(&mut left, 2, [1, 1]);
        assert_eq!(
            left.read_canvas(id, ResourceSeq(2), None).unwrap().size,
            [1, 1]
        );
        drop(left);
        let pixels = right.read_canvas(id, ResourceSeq(1), None).unwrap();
        assert_eq!(pixels.size, [2, 4]);
        assert_eq!(pixels.rgba, [0; 32]);
    }
}
