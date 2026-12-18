// SPDX-License-Identifier: MIT

use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use accesskit::{ActionRequest, TreeInfo, TreeUpdate};
use accesskit_winit::{Adapter, WindowEvent as AccessEvent};
use oxreact_assets::Pack;
use oxreact_gpu::{AdapterPreference, CanvasPixels, StaticWindowRenderer, WindowSurface};
use oxreact_types::{ScrollOffset, render::Viewport};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalPosition, LogicalSize},
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::{Window, WindowAttributes, WindowId},
};

use super::{
    Result, Size, message,
    scene::{Document, PERIOD, Readback, Scene},
};

enum Event {
    Access(accesskit_winit::Event),
    Ready(Box<Scene>),
    Canvas(Readback, mpsc::Sender<Result<CanvasPixels>>),
    Wake,
    Frame(Box<Frame>),
    Stopped,
}

impl From<accesskit_winit::Event> for Event {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::Access(event)
    }
}

enum Task {
    Input(WindowEvent),
    Action(ActionRequest),
}

struct Tick {
    size: Size,
    tasks: Vec<Task>,
    scroll: Vec<ScrollOffset>,
    accessibility: bool,
}

struct Frame {
    viewport: Viewport,
    next: Option<Instant>,
    tree: Option<TreeUpdate>,
}

fn render_document(document: &mut Document, tick: Tick) -> Result<Frame> {
    document.sync_scroll(&tick.scroll)?;
    document.resize(tick.size)?;
    for task in tick.tasks {
        match task {
            Task::Input(event) => {
                match &event {
                    WindowEvent::Focused(active) => {
                        document.window_state(*active, document.visible)?
                    }
                    WindowEvent::Occluded(hidden) => {
                        document.window_state(document.active, !hidden)?
                    }
                    _ => {}
                }
                document
                    .input
                    .window(&document.doc, event, tick.size.scale)?;
            }
            Task::Action(action) => document.input.action(&document.doc, action)?,
        }
    }
    let viewport = document.commit()?;
    let tree = if tick.accessibility {
        let mut tree = document.doc.bridge().accessibility()?;
        if let Some((_, root)) = tree.nodes.iter_mut().find(|(id, _)| *id == tree.root) {
            root.set_transform(accesskit::Affine::scale(viewport.scale));
        }
        Some(TreeUpdate {
            nodes: tree.nodes,
            tree: Some(TreeInfo::new(tree.root)),
            tree_id: accesskit::TreeId::ROOT,
            focus: tree.focus.unwrap_or(tree.root),
        })
    } else {
        None
    };
    Ok(Frame {
        viewport,
        next: document.next_frame(),
        tree,
    })
}

struct Worker {
    sender: mpsc::Sender<Tick>,
    handle: thread::JoinHandle<Result<()>>,
    canvas: Arc<Mutex<CanvasState>>,
}

// Only one call can be outstanding: the owning JS thread blocks on it.
#[derive(Default)]
enum CanvasState {
    #[default]
    Idle,
    Reading(mpsc::Sender<Result<CanvasPixels>>),
    Closed,
}

impl CanvasState {
    fn close(&mut self) {
        if let Self::Reading(reply) = std::mem::replace(self, Self::Closed) {
            let _ = reply.send(Err("canvas closed with the window".into()));
        }
    }
}

impl Worker {
    fn start(pack: Arc<Pack>, size: Size, proxy: EventLoopProxy<Event>) -> Result<Self> {
        let (sender, receiver) = mpsc::channel();
        let canvas = Arc::new(Mutex::new(CanvasState::Idle));
        let pending = canvas.clone();
        let handle = thread::Builder::new()
            .name("compact-document".into())
            .stack_size(16 << 20)
            .spawn(move || {
                // A startup error or panic must also wake an idle winit loop.
                struct Notify(EventLoopProxy<Event>);
                impl Drop for Notify {
                    fn drop(&mut self) {
                        let _ = self.0.send_event(Event::Stopped);
                    }
                }
                let _notify = Notify(proxy.clone());
                let requests = proxy.clone();
                let (mut document, scene) = Document::open(pack, size, move |read| {
                    let (reply, response) = mpsc::channel();
                    {
                        let mut state = pending.lock().map_err(message)?;
                        if matches!(*state, CanvasState::Closed) {
                            return Err("canvas renderer closed".into());
                        }
                        *state = CanvasState::Reading(reply.clone());
                    }
                    requests
                        .send_event(Event::Canvas(read, reply))
                        .map_err(|_| "canvas renderer closed")?;
                    let result = response.recv_timeout(Duration::from_secs(15));
                    let mut state = pending.lock().map_err(message)?;
                    if !matches!(*state, CanvasState::Closed) {
                        *state = CanvasState::Idle;
                    }
                    result.map_err(|e| format!("canvas readback: {e}"))?
                })?;
                let wake = proxy.clone();
                document.doc.bridge().set_waker(move || {
                    let _ = wake.send_event(Event::Wake);
                });
                let outcome = (|| {
                    if proxy.send_event(Event::Ready(Box::new(scene))).is_ok() {
                        for tick in receiver {
                            let frame = render_document(&mut document, tick)?;
                            if proxy.send_event(Event::Frame(Box::new(frame))).is_err() {
                                break;
                            }
                        }
                    }
                    Ok(())
                })();
                document.finish(outcome)
            })
            .map_err(message)?;
        Ok(Self {
            sender,
            handle,
            canvas,
        })
    }

    fn stop(self) -> Result<()> {
        self.canvas
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .close();
        drop(self.sender);
        self.handle.join().map_err(|_| "document thread panicked")?
    }
}

struct Native {
    adapter: Adapter,
    gpu: StaticWindowRenderer,
    window: Arc<Window>,
    worker: Worker,
    scene: Option<Box<Scene>>,
    pending: bool,
    dirty: bool,
    tasks: Vec<Task>,
    scroll: Vec<ScrollOffset>,
    accessibility: bool,
    wake: Option<Instant>,
}

fn viewport(window: &Window) -> Result<Size> {
    let scale = window.scale_factor();
    let size = window.inner_size().to_logical::<u32>(scale);
    Size::new(size.width.max(1), size.height.max(1), scale)
}

impl Native {
    fn new(
        events: &ActiveEventLoop,
        proxy: EventLoopProxy<Event>,
        attributes: WindowAttributes,
        pack: Arc<Pack>,
        preference: AdapterPreference,
    ) -> Result<Self> {
        let window = Arc::new(events.create_window(attributes).map_err(message)?);
        let adapter = Adapter::with_event_loop_proxy(events, &window, proxy.clone());
        let surface = WindowSurface::new(window.clone()).map_err(message)?;
        let size = window.inner_size();
        let gpu = pollster::block_on(StaticWindowRenderer::new(
            surface,
            [size.width, size.height],
            preference,
        ))
        .map_err(message)?;
        let worker = Worker::start(pack, viewport(&window)?, proxy)?;
        window.set_visible(true);
        Ok(Self {
            adapter,
            gpu,
            window,
            worker,
            scene: None,
            pending: false,
            dirty: false,
            tasks: vec![],
            scroll: vec![],
            accessibility: false,
            wake: None,
        })
    }

    fn redraw(&mut self) -> Result<()> {
        let physical = self.window.inner_size();
        if self.pending || self.scene.is_none() || physical.width == 0 || physical.height == 0 {
            self.dirty = true;
            return Ok(());
        }
        self.pending = true;
        self.dirty = false;
        self.wake = None;
        self.worker
            .sender
            .send(Tick {
                size: viewport(&self.window)?,
                tasks: std::mem::take(&mut self.tasks),
                scroll: std::mem::take(&mut self.scroll),
                accessibility: self.accessibility,
            })
            .map_err(|_| "document thread closed".into())
    }

    fn present(&mut self, frame: Frame) -> Result<bool> {
        self.pending = false;
        let scene = self.scene.as_mut().ok_or("render stream not connected")?;
        scene.adopt(frame.viewport, Some(self.gpu.renderer_mut()))?;
        let committed = scene.current()?;
        let area = committed.frame.window_ime_area();
        self.window.set_ime_allowed(area.is_some());
        if let Some(area) = area {
            self.window.set_ime_cursor_area(
                LogicalPosition::new(area.origin.x, area.origin.y),
                LogicalSize::new(area.size.width, area.size.height),
            );
        }
        self.gpu.render(committed).map_err(message)?;
        let size = self.window.inner_size();
        let shown = self
            .gpu
            .present([size.width, size.height], || {
                self.window.pre_present_notify()
            })
            .map_err(message)?;
        if shown {
            self.scroll = scene.presented();
        }
        if self.accessibility
            && let Some(tree) = frame.tree
        {
            self.adapter.update_if_active(|| tree);
        }
        self.wake = frame.next;
        if scene.animating || !shown {
            let deadline = Instant::now() + PERIOD;
            self.wake = Some(self.wake.map_or(deadline, |wake| wake.min(deadline)));
        }
        if self.dirty || !self.scroll.is_empty() || !self.tasks.is_empty() {
            self.window.request_redraw();
        }
        Ok(shown)
    }
}

struct App {
    pack: Arc<Pack>,
    attributes: WindowAttributes,
    proxy: EventLoopProxy<Event>,
    native: Option<Native>,
    first: bool,
    frames: Option<u32>,
    error: Option<String>,
    preference: AdapterPreference,
}

impl App {
    fn fail(&mut self, events: &ActiveEventLoop, error: String) {
        self.error.get_or_insert(error);
        events.exit();
    }
}

impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.native.is_none() {
            match Native::new(
                events,
                self.proxy.clone(),
                self.attributes.clone(),
                self.pack.clone(),
                self.preference,
            ) {
                Ok(native) => self.native = Some(native),
                Err(e) => self.fail(events, e),
            }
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
        match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => events.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(e) = native.redraw() {
                    self.fail(events, e)
                }
            }
            WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Resized(_) => {
                native.window.request_redraw()
            }
            WindowEvent::CursorMoved { .. }
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::ModifiersChanged(_)
            | WindowEvent::Focused(_)
            | WindowEvent::Occluded(_)
            | WindowEvent::KeyboardInput { .. }
            | WindowEvent::Ime(_) => {
                if matches!(event, WindowEvent::CursorMoved { .. })
                    && matches!(
                        native.tasks.last(),
                        Some(Task::Input(WindowEvent::CursorMoved { .. }))
                    )
                {
                    native.tasks.pop();
                }
                native.tasks.push(Task::Input(event));
                native.window.request_redraw();
            }
            _ => {}
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: Event) {
        let Some(native) = &mut self.native else {
            return;
        };
        match event {
            Event::Ready(scene) => {
                native.scene = Some(scene);
                native.window.request_redraw();
            }
            Event::Stopped => events.exit(),
            Event::Canvas(read, reply) => {
                let _ = reply.send(read.execute(native.gpu.renderer_mut()));
            }
            Event::Wake => native.window.request_redraw(),
            Event::Frame(frame) => match native.present(*frame) {
                Err(e) => self.fail(events, e),
                Ok(true) => {
                    if self.first {
                        self.first = false;
                        if self.frames.is_some() {
                            eprintln!("oxreact-compact presented its first frame");
                        }
                    }
                    if let Some(remaining) = &mut self.frames {
                        *remaining -= 1;
                        if *remaining == 0 {
                            events.exit()
                        } else {
                            native.window.request_redraw()
                        }
                    }
                }
                Ok(false) => {}
            },
            Event::Access(request) if request.window_id == native.window.id() => {
                match request.window_event {
                    AccessEvent::InitialTreeRequested => native.accessibility = true,
                    AccessEvent::AccessibilityDeactivated => native.accessibility = false,
                    AccessEvent::ActionRequested(action) if native.accessibility => {
                        native.tasks.push(Task::Action(action))
                    }
                    _ => return,
                }
                native.window.request_redraw();
            }
            _ => {}
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. })
            && let Some(native) = &mut self.native
        {
            native.wake = None;
            native.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let wake = self.native.as_ref().and_then(|native| native.wake);
        events.set_control_flow(wake.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

pub(super) fn run(
    pack: Arc<Pack>,
    size: Size,
    title: String,
    resizable: bool,
    frames: Option<u32>,
    preference: AdapterPreference,
) -> Result<()> {
    let events = EventLoop::<Event>::with_user_event()
        .build()
        .map_err(message)?;
    let attributes = Window::default_attributes()
        .with_visible(false)
        .with_title(title)
        .with_resizable(resizable)
        .with_inner_size(LogicalSize::new(size.width, size.height));
    let mut app = App {
        pack,
        attributes,
        proxy: events.create_proxy(),
        native: None,
        first: true,
        frames,
        error: None,
        preference,
    };
    let result = events.run_app(&mut app);
    if let Some(native) = app.native {
        native.worker.stop()?;
    }
    if let Some(error) = app.error {
        return Err(error);
    }
    result.map_err(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_shutdown_cancels_a_synchronous_read_before_joining() {
        let (reply, response) = mpsc::channel();
        let mut state = CanvasState::Reading(reply);
        state.close();
        assert!(response.try_recv().unwrap().is_err());
        assert!(matches!(state, CanvasState::Closed));
    }
}
