// SPDX-License-Identifier: MIT
//! The interactive window: one thread runs the document, the compiled
//! root, the input controller and the GPU. Pointer and keyboard input goes
//! through the painter's hit test and the native controller; AccessKit
//! gets the engine's accessibility tree and its click and focus actions.

use std::sync::Arc;
use std::time::Instant;

use accesskit::{Action, ActionRequest, TreeInfo, TreeUpdate};
use accesskit_winit::{Adapter, WindowEvent as AccessEvent};
use oxreact_assets::Pack;
use oxreact_gpu::{AdapterPreference, StaticWindowRenderer, WindowSurface};
use oxreact_types::{NodeId, Point};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

use super::host::{RootHost, viewport};
use super::scene::Scene;
use super::ua::{Modifiers, PointerKind};
use crate::ir::Program;

#[derive(Debug)]
pub enum Event {
    Access(accesskit_winit::Event),
}

impl From<accesskit_winit::Event> for Event {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::Access(event)
    }
}

#[derive(Debug)]
pub struct Options {
    pub width: u32,
    pub height: u32,
    pub title: String,
    pub frames: Option<u32>,
    pub adapter: AdapterPreference,
}

struct Native<'p> {
    window: Arc<Window>,
    adapter: Adapter,
    gpu: StaticWindowRenderer,
    host: RootHost<'p>,
    scene: Scene,
    position: Point,
    buttons: u16,
    /// The raw node the pointer was last delivered to.
    last_hit: Option<NodeId>,
    modifiers: ModifiersState,
    accessibility: bool,
    active: bool,
}

struct App<'p> {
    pack: &'p Pack,
    program: Option<Program>,
    options: Options,
    proxy: EventLoopProxy<Event>,
    native: Option<Native<'p>>,
    error: Option<String>,
    presented: u32,
}

impl<'p> Native<'p> {
    fn new(
        events: &ActiveEventLoop,
        proxy: EventLoopProxy<Event>,
        pack: &'p Pack,
        program: Program,
        options: &Options,
    ) -> Result<Self, String> {
        let attributes = Window::default_attributes()
            .with_visible(false)
            .with_title(options.title.clone())
            .with_inner_size(LogicalSize::new(options.width, options.height));
        let window = Arc::new(
            events
                .create_window(attributes)
                .map_err(|e| e.to_string())?,
        );
        let adapter = Adapter::with_event_loop_proxy(events, &window, proxy);
        let surface = WindowSurface::new(window.clone()).map_err(|e| e.to_string())?;
        let size = window.inner_size();
        let gpu = pollster::block_on(StaticWindowRenderer::new(
            surface,
            [size.width, size.height],
            options.adapter,
        ))
        .map_err(|e| e.to_string())?;
        let scale = window.scale_factor();
        let logical = size.to_logical::<u32>(scale);
        let (scene, resources) = Scene::new();
        let host = RootHost::open(
            pack,
            program,
            (logical.width.max(1), logical.height.max(1), scale),
            resources,
        )?;
        window.set_visible(true);
        Ok(Self {
            window,
            adapter,
            gpu,
            host,
            scene,
            position: Point { x: -1., y: -1. },
            last_hit: None,
            buttons: 0,
            modifiers: ModifiersState::empty(),
            accessibility: false,
            active: true,
        })
    }

    fn pointer(&mut self, kind: PointerKind, button: i16) -> Result<(), String> {
        let hit = self.scene.hit(self.position).map(|h| h.target);
        self.last_hit = hit;
        self.host.pointer(kind, hit, button, self.buttons)
    }

    /// After a presentation, a stationary pointer over content that moved
    /// gets a boundary update, as the V8 host and Chromium deliver it.
    /// Returns whether another frame is needed.
    fn boundary(&mut self) -> Result<bool, String> {
        if self.position.x < 0. || self.position.y < 0. {
            return Ok(false);
        }
        let hit = self.scene.hit(self.position).map(|h| h.target);
        if hit == self.last_hit {
            return Ok(false);
        }
        self.last_hit = hit;
        self.host.boundary(hit)?;
        Ok(true)
    }

    fn input(&mut self, event: &WindowEvent) -> Result<bool, String> {
        match event {
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::Focused(active) => self.active = *active,
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f32>(self.window.scale_factor());
                self.position = Point { x: p.x, y: p.y };
                self.pointer(PointerKind::Move, -1)?;
            }
            WindowEvent::CursorLeft { .. } if self.buttons == 0 => {
                self.position = Point { x: -1., y: -1. };
                self.pointer(PointerKind::Move, -1)?;
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let (index, mask) = match button {
                    MouseButton::Left => (0, 1),
                    MouseButton::Middle => (1, 4),
                    MouseButton::Right => (2, 2),
                    _ => return Ok(false),
                };
                let pressed = *state == ElementState::Pressed;
                if pressed {
                    self.buttons |= mask;
                } else {
                    self.buttons &= !mask;
                }
                let kind = if pressed {
                    PointerKind::Down
                } else {
                    PointerKind::Up
                };
                self.pointer(kind, index)?;
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                let key = match &event.logical_key {
                    Key::Character(text) => text.to_string(),
                    Key::Named(NamedKey::Space) => " ".into(),
                    Key::Named(NamedKey::Tab) => "Tab".into(),
                    Key::Named(NamedKey::Enter) => "Enter".into(),
                    Key::Named(NamedKey::Escape) => "Escape".into(),
                    Key::Named(NamedKey::Shift) => "Shift".into(),
                    Key::Named(NamedKey::Control) => "Control".into(),
                    Key::Named(NamedKey::Alt) => "Alt".into(),
                    Key::Named(NamedKey::Super) => "Meta".into(),
                    Key::Named(other) => format!("{other:?}"),
                    _ => "Unidentified".into(),
                };
                let modifiers = Modifiers {
                    shift: self.modifiers.shift_key(),
                    ctrl: self.modifiers.control_key(),
                    alt: self.modifiers.alt_key(),
                    meta: self.modifiers.super_key(),
                };
                self.host
                    .key(event.state == ElementState::Pressed, &key, modifiers)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn action(&mut self, request: ActionRequest) -> Result<(), String> {
        if request.target_tree != accesskit::TreeId::ROOT {
            return Ok(());
        }
        let Some(id) = self.host.accessibility_target(request.target_node) else {
            return Ok(());
        };
        match request.action {
            Action::Click => self.host.activate(id),
            Action::Focus => self.host.focus(id),
            _ => Ok(()),
        }
    }

    fn redraw(&mut self) -> Result<bool, String> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(false);
        }
        let scale = self.window.scale_factor();
        let logical = size.to_logical::<u32>(scale);
        let viewport = viewport(logical.width.max(1), logical.height.max(1), scale, 0)?;
        let tick = self.host.frame(Some(viewport))?;
        self.scene.commit(&self.host, &tick, self.active)?;
        self.scene
            .adopt(tick.viewport, Some(self.gpu.renderer_mut()))?;
        self.gpu
            .render(self.scene.current()?)
            .map_err(|e| e.to_string())?;
        let shown = self
            .gpu
            .present([size.width, size.height], || {
                self.window.pre_present_notify()
            })
            .map_err(|e| e.to_string())?;
        if shown {
            self.scene.presented();
            if self.boundary()? {
                self.window.request_redraw();
            }
        }
        if self.accessibility {
            let mut tree = self.host.accessibility()?;
            if let Some((_, root)) = tree.nodes.iter_mut().find(|(id, _)| *id == tree.root) {
                root.set_transform(accesskit::Affine::scale(scale));
            }
            let update = TreeUpdate {
                nodes: tree.nodes,
                tree: Some(TreeInfo::new(tree.root)),
                tree_id: accesskit::TreeId::ROOT,
                focus: tree.focus.unwrap_or(tree.root),
            };
            self.adapter.update_if_active(|| update);
        }
        Ok(shown)
    }
}

impl App<'_> {
    fn fail(&mut self, events: &ActiveEventLoop, error: String) {
        self.error.get_or_insert(error);
        events.exit();
    }
}

impl ApplicationHandler<Event> for App<'_> {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.native.is_some() {
            return;
        }
        let Some(program) = self.program.take() else {
            return;
        };
        match Native::new(
            events,
            self.proxy.clone(),
            self.pack,
            program,
            &self.options,
        ) {
            Ok(native) => {
                native.window.request_redraw();
                self.native = Some(native);
            }
            Err(e) => self.fail(events, e),
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(native) = &mut self.native else {
            return;
        };
        if native.window.id() != id {
            return;
        }
        native.adapter.process_event(&native.window, &event);
        let outcome = match &event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => {
                events.exit();
                return;
            }
            WindowEvent::RedrawRequested => match native.redraw() {
                Ok(true) => {
                    self.presented += 1;
                    if self.presented == 1 {
                        eprintln!(
                            "oxreact-roots-app presented its first frame at {:?}",
                            Instant::now()
                        );
                    }
                    if let Some(limit) = self.options.frames {
                        if self.presented >= limit {
                            events.exit();
                        } else {
                            native.window.request_redraw();
                        }
                    }
                    Ok(())
                }
                Ok(false) => Ok(()),
                Err(e) => Err(e),
            },
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                native.window.request_redraw();
                Ok(())
            }
            _ => match native.input(&event) {
                Ok(true) => {
                    native.window.request_redraw();
                    Ok(())
                }
                Ok(false) => Ok(()),
                Err(e) => Err(e),
            },
        };
        if let Err(e) = outcome {
            self.fail(events, e);
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: Event) {
        let Some(native) = &mut self.native else {
            return;
        };
        let Event::Access(request) = event;
        if request.window_id != native.window.id() {
            return;
        }
        let outcome = match request.window_event {
            AccessEvent::InitialTreeRequested => {
                native.accessibility = true;
                Ok(())
            }
            AccessEvent::AccessibilityDeactivated => {
                native.accessibility = false;
                Ok(())
            }
            AccessEvent::ActionRequested(action) if native.accessibility => native.action(action),
            _ => return,
        };
        native.window.request_redraw();
        if let Err(e) = outcome {
            self.fail(events, e);
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        events.set_control_flow(ControlFlow::Wait);
    }
}

/// Opens the window and runs until it closes or `frames` were presented.
pub fn run(pack: &Pack, program: Program, options: Options) -> Result<(), String> {
    let events = EventLoop::<Event>::with_user_event()
        .build()
        .map_err(|e| e.to_string())?;
    let mut app = App {
        pack,
        program: Some(program),
        proxy: events.create_proxy(),
        options,
        native: None,
        error: None,
        presented: 0,
    };
    let result = events.run_app(&mut app);
    if let Some(error) = app.error {
        return Err(error);
    }
    result.map_err(|e| e.to_string())
}
