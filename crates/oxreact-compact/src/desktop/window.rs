// SPDX-License-Identifier: MIT

#[cfg(all(feature = "developer-tools", target_os = "linux"))]
mod automation;
mod pipeline;
#[cfg(all(feature = "developer-tools", target_os = "linux"))]
use super::control::{self, Call, Services};
#[cfg(all(feature = "developer-tools", target_os = "linux"))]
pub(super) use automation::Automation;

use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use accesskit::{ActionRequest, TreeInfo, TreeUpdate};
use accesskit_winit::{Adapter, WindowEvent as AccessEvent};
use oxreact_assets::Pack;
use oxreact_gpu::{AdapterPreference, CanvasPixels, StaticWindowRenderer, WindowSurface};
use oxreact_types::{ScrollOffset, render::FrameTick};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalPosition, LogicalSize, PhysicalSize},
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::{Window, WindowAttributes, WindowId},
};

use super::{
    Result, Size, message,
    scene::{Document, PERIOD, Readback, Scene},
};

use oxreact_types::{
    host::{HostError, HostRequest, HostValue},
    native::WindowOp,
};

enum Event {
    Platform(HostRequest, oxreact_compact::bridge::Reply),
    #[cfg(feature = "app-runtime")]
    AppCommand(oxreact_types::native::WindowOp),
    Access(accesskit_winit::Event),
    Ready(Box<Scene>),
    Canvas(Readback, mpsc::Sender<Result<CanvasPixels>>),
    Wake,
    Frame(Box<Frame>),
    Stopped,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    Control(Call),
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    Disconnected,
}

impl From<accesskit_winit::Event> for Event {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::Access(event)
    }
}

enum Task {
    LeaveFullscreen,
    Input(WindowEvent, Instant),
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    Control(Call),
    Action(ActionRequest),
}

impl Task {
    // Leave pointer motion in the UI queue so a burst can still coalesce.
    // A queued lifecycle or controller request is an ordering barrier.
    fn can_start_early(&self) -> bool {
        match self {
            Self::Input(event, _) => matches!(
                event,
                WindowEvent::MouseWheel { .. }
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::KeyboardInput { .. }
                    | WindowEvent::Ime(_)
            ),
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            Self::Control(call) => match call.method.as_str() {
                "input.wheel" | "input.key" | "input.ime" => true,
                "input.pointer" => call.params["kind"] != "move",
                _ => false,
            },
            _ => false,
        }
    }
}

struct Tick {
    vsync: Instant,
    interval: Duration,
    lead: Duration,
    accessibility: bool,
}

struct Batch {
    tick: Option<Tick>,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    recording: bool,
    size: Size,
    tasks: Vec<Task>,
    scroll: Option<Vec<ScrollOffset>>,
}

// Bound the document queue to one early input between presentations.
// The next tick follows on the same channel with the remaining tasks.
// Only the first batch reconciles the pointer and consumes scroll echoes.
enum InputPhase {
    Waiting,
    Presented(Size, Vec<ScrollOffset>),
    Started,
}

impl InputPhase {
    fn ready(&self, tasks: &[Task]) -> Option<Size> {
        match (self, tasks) {
            (Self::Presented(size, _), [task]) if task.can_start_early() => Some(*size),
            _ => None,
        }
    }

    fn take_scroll(&mut self, rendering: bool) -> Option<Vec<ScrollOffset>> {
        let next = if rendering {
            Self::Waiting
        } else {
            Self::Started
        };
        match std::mem::replace(self, next) {
            Self::Waiting => Some(vec![]),
            Self::Presented(_, offsets) => Some(offsets),
            Self::Started => None,
        }
    }
}

struct Frame {
    size: Size,
    mouse: Option<oxreact_types::Point>,
    tick: FrameTick,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    waits: Vec<automation::Wait>,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    samples: Vec<control::Sample>,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    quiet: bool,
    next: Option<Instant>,
    tree: Option<TreeUpdate>,
}

fn process_batch(
    document: &mut Document,
    batch: Batch,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))] services: &std::cell::RefCell<
        Services,
    >,
) -> Result<Option<Frame>> {
    debug_assert!(
        batch.tick.is_some() || matches!(&batch.tasks[..], [task] if task.can_start_early())
    );
    if let Some(scroll) = &batch.scroll {
        document.sync_scroll(scroll)?;
    }
    document.resize(batch.size)?;
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    let mut waits = vec![];
    for task in batch.tasks {
        match task {
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            Task::Control(call) => {
                document.input.received = batch.recording.then_some(call.received);
                match call.method.as_str() {
                    "frame.nextPresented"
                    | "frame.waitIdle"
                    | "frame.screenshot"
                    | "app.quit"
                    | "memory.sample" => {
                        if let Some(wait) = automation::Wait::new(call) {
                            waits.push(wait);
                        }
                    }
                    _ => {
                        let response =
                            control::dispatch(document, services, &call.method, &call.params);
                        if matches!(
                            call.method.as_str(),
                            "input.key" | "input.ime" | "input.pointer" | "input.wheel"
                        ) && let Err(error) = &response
                        {
                            return Err(format!("input dispatch failed: {error}"));
                        }
                        call.respond(response);
                    }
                }
            }
            Task::Input(event, _received) => {
                #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                {
                    document.input.received = batch.recording.then_some(_received);
                }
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
                    .window(&document.doc, event, batch.size.scale)?;
            }
            Task::LeaveFullscreen => document.doc.fullscreen_changed(false)?,
            Task::Action(action) => document.input.action(&document.doc, action)?,
        }
    }
    let Some(tick) = batch.tick else {
        // Input ran against the presented hit tree. Leave rAF, paint,
        // samples and the actual publication to the next real redraw.
        return Ok(None);
    };
    let frame_tick = document.commit_at(tick.vsync, tick.interval, tick.lead)?;
    let viewport = frame_tick.viewport;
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
    Ok(Some(Frame {
        size: batch.size,
        mouse: document.doc.mouse_target().map(|(point, _)| point),
        tick: frame_tick,
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        waits,
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        samples: std::mem::take(&mut document.input.samples),
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        quiet: !document.doc.bridge().has_running_animations()
            && !document.doc.next_wake().is_some_and(|d| d.is_zero()),
        next: document.next_frame(),
        tree,
    }))
}

struct Worker {
    sender: mpsc::Sender<Batch>,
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
    fn start(
        pack: Arc<Pack>,
        proxy: EventLoopProxy<Event>,
        initialize: impl FnOnce() -> Result<(StaticWindowRenderer, (Size, bool))>,
    ) -> Result<(Self, StaticWindowRenderer)> {
        let (sender, receiver) = mpsc::channel();
        let canvas = Arc::new(Mutex::new(CanvasState::Idle));
        let pending = canvas.clone();
        let stopped = proxy.clone();
        let (handle, gpu) = pipeline::start(
            move || oxreact_compact::PreparedPack::try_from(pack),
            initialize,
            move || {
                let _ = stopped.send_event(Event::Stopped);
            },
            move |pack, (size, controlled)| {
                let system = (!controlled)
                    .then(super::services::SystemServices::start)
                    .transpose()?;
                let requests = proxy.clone();
                #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                let services = std::rc::Rc::new(std::cell::RefCell::new(Services::default()));
                let mut bootstrap = Some(oxreact_gpu::StartupSpan::new(
                    "document-bootstrap-and-first-commit",
                ));
                let (mut document, scene) = Document::open_with(
                    pack,
                    size,
                    move |read| {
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
                    },
                    |_bridge| {
                        if let Some(system) = &system {
                            let platform = proxy.clone();
                            system.install(_bridge, move |request, reply| {
                                if let Err(winit::event_loop::EventLoopClosed(Event::Platform(
                                    _,
                                    reply,
                                ))) = platform.send_event(Event::Platform(request, reply))
                                {
                                    reply(Err(HostError {
                                        name: "AbortError".into(),
                                        message: "window closed".into(),
                                    }));
                                }
                            });
                        }
                        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                        if controlled {
                            Services::install(services.clone(), _bridge);
                        }
                    },
                )?;
                #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                if controlled {
                    document.input.menu = Some(services.borrow().menu.clone());
                }
                let wake = proxy.clone();
                document.doc.bridge().set_waker(move || {
                    let _ = wake.send_event(Event::Wake);
                });
                let outcome = (|| {
                    if proxy.send_event(Event::Ready(Box::new(scene))).is_ok() {
                        for batch in receiver {
                            let Some(frame) = process_batch(
                                &mut document,
                                batch,
                                #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                                &services,
                            )?
                            else {
                                continue;
                            };
                            drop(bootstrap.take());
                            if proxy.send_event(Event::Frame(Box::new(frame))).is_err() {
                                break;
                            }
                        }
                    }
                    Ok(())
                })();
                document.finish(outcome)
            },
        )?;
        Ok((
            Self {
                sender,
                handle,
                canvas,
            },
            gpu,
        ))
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
    zoom: f64,
    fullscreen: bool,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    automation: Automation,
    first: bool,
    adapter: Adapter,
    gpu: StaticWindowRenderer,
    window: Arc<Window>,
    worker: Worker,
    scene: Option<Box<Scene>>,
    pending: bool,
    dirty: bool,
    tasks: Vec<Task>,
    input_phase: InputPhase,
    accessibility: bool,
    wake: Option<Instant>,
}

fn viewport(
    window: &Window,
    physical: PhysicalSize<u32>,
    zoom: f64,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))] automation: &Automation,
) -> Result<Size> {
    let scale = window.scale_factor();
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    let scale = automation.scale.unwrap_or(scale);
    let scale = scale * zoom;
    let size = physical.to_logical::<u32>(scale);
    Size::new(size.width.max(1), size.height.max(1), scale)
}

impl Native {
    fn new(
        events: &ActiveEventLoop,
        proxy: EventLoopProxy<Event>,
        attributes: WindowAttributes,
        pack: Arc<Pack>,
        preference: AdapterPreference,
        #[cfg(all(feature = "developer-tools", target_os = "linux"))] mut automation: Automation,
    ) -> Result<Self> {
        let window = {
            let _span = oxreact_gpu::StartupSpan::new("create-window");
            Arc::new(events.create_window(attributes).map_err(message)?)
        };
        let adapter = Adapter::with_event_loop_proxy(events, &window, proxy.clone());
        let (worker, gpu) = Worker::start(pack, proxy.clone(), || {
            let surface = WindowSurface::new(window.clone()).map_err(message)?;
            let size = window.inner_size();
            let gpu = pollster::block_on(StaticWindowRenderer::new(
                surface,
                [size.width, size.height],
                preference,
            ))
            .map_err(message)?;
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            let (gpu, controlled) = {
                let mut gpu = gpu;
                let controlled = automation.listen(proxy.clone(), gpu.renderer_mut())?;
                (gpu, controlled)
            };
            #[cfg(not(all(feature = "developer-tools", target_os = "linux")))]
            let controlled = false;
            let size = viewport(
                &window,
                window.inner_size(),
                1.,
                #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                &automation,
            )?;
            Ok((gpu, (size, controlled)))
        })?;
        window.set_visible(true);
        Ok(Self {
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            automation,
            first: true,
            zoom: 1.,
            fullscreen: false,
            adapter,
            gpu,
            window,
            worker,
            scene: None,
            pending: false,
            dirty: false,
            tasks: vec![],
            input_phase: InputPhase::Waiting,
            accessibility: false,
            wake: None,
        })
    }

    fn command(&mut self, events: &ActiveEventLoop, op: WindowOp) -> Result<()> {
        match op {
            WindowOp::Focus => self.window.focus_window(),
            WindowOp::SetTitle(title) => self.window.set_title(&title),
            WindowOp::SetZoom(factor) if factor.is_finite() && factor > 0. => {
                self.zoom = factor.clamp(0.25, 5.);
                self.window.request_redraw();
            }
            WindowOp::Close => events.exit(),
            WindowOp::Exit(code) => {
                super::EXIT_CODE.store(code, std::sync::atomic::Ordering::Relaxed);
                events.exit();
            }
            WindowOp::RequestClose => {
                #[cfg(feature = "app-runtime")]
                if !oxreact_compact::native_runtime::allow_close() {
                    return Ok(());
                }
                events.exit();
            }
            _ => return Err(format!("unsupported window operation {op:?}")),
        }
        Ok(())
    }

    fn redraw(&mut self) -> Result<()> {
        let physical = self.window.inner_size();
        if self.pending || self.scene.is_none() || physical.width == 0 || physical.height == 0 {
            self.dirty = true;
            return Ok(());
        }
        let vsync = Instant::now();
        let interval = self
            .window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .filter(|hz| (1000..=1_000_000).contains(hz))
            .map_or(PERIOD, |hz| Duration::from_secs_f64(1000. / f64::from(hz)));
        let lead = Duration::from_millis(2);
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        let (interval, lead) = {
            let period = interval.max(self.automation.interval.unwrap_or_default());
            if self.automation.interval.is_some() {
                if let Some(target) = self.automation.target
                    && vsync < target
                {
                    self.wake = Some(target);
                    return Ok(());
                }
                let anchor = self
                    .automation
                    .target
                    .filter(|t| vsync.saturating_duration_since(*t) < period / 2)
                    .unwrap_or(vsync);
                self.automation.target = Some(anchor + period);
            }
            (
                period,
                if self.automation.recording() {
                    self.automation.encode
                } else {
                    lead
                },
            )
        };
        let lead = (lead + Duration::from_micros(500)).clamp(interval / 8, interval - interval / 8);
        self.pending = true;
        self.dirty = false;
        self.wake = None;
        self.send_batch(
            self.size(physical)?,
            Some(Tick {
                vsync,
                interval,
                lead,
                accessibility: self.accessibility,
            }),
        )
    }

    fn size(&self, physical: PhysicalSize<u32>) -> Result<Size> {
        viewport(
            &self.window,
            physical,
            self.zoom,
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            &self.automation,
        )
    }

    fn send_batch(&mut self, size: Size, tick: Option<Tick>) -> Result<()> {
        self.worker
            .sender
            .send(Batch {
                scroll: self.input_phase.take_scroll(tick.is_some()),
                tick,
                #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                recording: self.automation.recording(),
                size,
                tasks: std::mem::take(&mut self.tasks),
            })
            .map_err(|_| "document thread closed".into())
    }

    fn request_input_redraw(&mut self) -> Result<()> {
        // The compositor may throttle redraw requests until the next vsync.
        // Let the document handle input while it would otherwise be idle.
        if let Some(size) = self.input_phase.ready(&self.tasks) {
            let physical = self.window.inner_size();
            if physical.width != 0 && physical.height != 0 && self.size(physical)? == size {
                self.send_batch(size, None)?;
            }
        }
        self.window.request_redraw();
        Ok(())
    }

    fn present(&mut self, frame: Frame) -> Result<bool> {
        self.pending = false;
        let scene = self.scene.as_mut().ok_or("render stream not connected")?;
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        self.automation.inputs(frame.samples);
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        let uploads = self
            .automation
            .recording()
            .then(oxreact_gpu::UploadScope::begin);
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        let latch = Instant::now();
        let span = self
            .first
            .then(|| oxreact_gpu::StartupSpan::new("first-resource-drain-and-latch"));
        scene.adopt(frame.tick.viewport, Some(self.gpu.renderer_mut()))?;
        drop(span);
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        let latched = Instant::now();
        let committed = scene.current()?;
        let area = committed.frame.window_ime_area();
        self.window.set_ime_allowed(area.is_some());
        if let Some(area) = area {
            self.window.set_ime_cursor_area(
                LogicalPosition::new(
                    f64::from(area.origin.x) * self.zoom,
                    f64::from(area.origin.y) * self.zoom,
                ),
                LogicalSize::new(
                    f64::from(area.size.width) * self.zoom,
                    f64::from(area.size.height) * self.zoom,
                ),
            );
        }
        let span = self
            .first
            .then(|| oxreact_gpu::StartupSpan::new("first-render-encode"));
        self.gpu.render(committed).map_err(message)?;
        drop(span);
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        let encoded = Instant::now();
        let span = self
            .first
            .then(|| oxreact_gpu::StartupSpan::new("first-surface-present"));
        let size = self.window.inner_size();
        let shown = self
            .gpu
            .present([size.width, size.height], || {
                #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                if self.automation.interval.is_some() {
                    return;
                }
                self.window.pre_present_notify()
            })
            .map_err(message)?;
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        let submitted = Instant::now();
        drop(span);
        if shown {
            self.first = false;
        }
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        {
            self.automation.record(
                frame.tick,
                committed,
                [latch, latched, encoded, submitted],
                uploads,
                shown,
                self.gpu.renderer_mut(),
            );
            let quiet = frame.quiet && !scene.animating && self.tasks.is_empty() && !self.dirty;
            self.dirty |= self.automation.presented(
                frame.waits,
                committed,
                self.gpu.renderer_mut(),
                shown.then_some(submitted),
                quiet,
            );
        }
        if shown {
            let before = scene.hit_under(frame.mouse);
            self.input_phase = InputPhase::Presented(frame.size, scene.presented());
            self.dirty |= before != scene.hit_under(frame.mouse);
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
        if self.dirty
            || matches!(&self.input_phase, InputPhase::Presented(_, v) if !v.is_empty())
            || !self.tasks.is_empty()
        {
            self.request_input_redraw()?;
        }
        Ok(shown)
    }
}

struct App {
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    automation: Option<Automation>,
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
                #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                self.automation.take().expect("one window"),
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
            #[cfg(feature = "app-runtime")]
            WindowEvent::CloseRequested if !oxreact_compact::native_runtime::allow_close() => {}
            WindowEvent::CloseRequested | WindowEvent::Destroyed => events.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(e) = native.redraw() {
                    self.fail(events, e)
                }
            }
            WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Resized(_) => {
                if native.fullscreen && native.window.fullscreen().is_none() {
                    native.fullscreen = false;
                    native.tasks.push(Task::LeaveFullscreen);
                }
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
                        Some(Task::Input(WindowEvent::CursorMoved { .. }, _))
                    )
                {
                    native.tasks.pop();
                }
                native.tasks.push(Task::Input(event, Instant::now()));
                if let Err(error) = native.request_input_redraw() {
                    self.fail(events, error);
                }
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
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            Event::Disconnected => events.exit(),
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            Event::Control(call) => {
                if call.method == "app.quit"
                    && (native.window.inner_size().width == 0
                        || native.window.inner_size().height == 0)
                {
                    call.respond(Ok(serde_json::Value::Null));
                    return;
                }
                Automation::enqueue(call, &mut native.tasks);
                if let Err(error) = native.request_input_redraw() {
                    self.fail(events, error);
                }
            }
            Event::Canvas(read, reply) => {
                let _ = reply.send(read.execute(native.gpu.renderer_mut()));
            }
            #[cfg(feature = "app-runtime")]
            Event::AppCommand(command) => {
                if let Err(error) = native.command(events, command) {
                    eprintln!("compact: {error}");
                }
            }
            Event::Platform(request, reply) => {
                let result = match request {
                    HostRequest::Fullscreen { enter, .. } => {
                        native.window.set_fullscreen(
                            enter.then_some(winit::window::Fullscreen::Borderless(None)),
                        );
                        native.fullscreen = enter;
                        Ok(())
                    }
                    HostRequest::Window { op, .. } => native.command(events, op),
                    _ => Err("unexpected platform request".into()),
                };
                reply(
                    result
                        .map(|()| HostValue::Done)
                        .map_err(|message| HostError {
                            name: "WindowError".into(),
                            message,
                        }),
                );
            }
            Event::Wake => native.window.request_redraw(),
            Event::Frame(frame) => match native.present(*frame) {
                Err(e) => self.fail(events, e),
                Ok(true) => {
                    if self.first {
                        self.first = false;
                        if self.frames.is_some()
                            || std::env::var_os("OXREACT_STARTUP_PROFILE").is_some()
                        {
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
    #[cfg(all(feature = "developer-tools", target_os = "linux"))] mut automation: Automation,
    frames: Option<u32>,
    preference: AdapterPreference,
) -> Result<()> {
    let events = EventLoop::<Event>::with_user_event()
        .build()
        .map_err(message)?;
    #[cfg(feature = "app-runtime")]
    {
        let proxy = events.create_proxy();
        oxreact_compact::native_runtime::connect(move |command| {
            let _ = proxy.send_event(Event::AppCommand(command));
        });
    }
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    drop(automation.startup.take());
    let attributes = Window::default_attributes()
        .with_visible(false)
        .with_title(title)
        .with_resizable(resizable)
        .with_inner_size(LogicalSize::new(size.width, size.height));
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    let attributes = if let Some(scale) = automation.scale {
        attributes
            .with_inner_size(LogicalSize::new(size.width, size.height).to_physical::<u32>(scale))
    } else {
        attributes
    };
    let mut app = App {
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        automation: Some(automation),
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
        let stopped = native.worker.stop();
        #[cfg(all(feature = "developer-tools", target_os = "linux"))]
        native.automation.finish()?;
        stopped?;
    }
    if let Some(error) = app.error {
        return Err(error);
    }
    result.map_err(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wheel(dy: f64) -> Task {
        Task::Input(
            WindowEvent::MouseWheel {
                device_id: winit::event::DeviceId::dummy(),
                delta: winit::event::MouseScrollDelta::PixelDelta(
                    winit::dpi::PhysicalPosition::new(0., -dy),
                ),
                phase: winit::event::TouchPhase::Moved,
            },
            Instant::now(),
        )
    }

    #[test]
    fn input_waits_for_presentation_and_respects_ordering_barriers() {
        let size = Size::new(128, 96, 1.).unwrap();
        let offsets = vec![ScrollOffset {
            owner: oxreact_types::DocumentId::ROOT.node(oxreact_types::NodeId::new(1, 0).unwrap()),
            offset: oxreact_types::Point { x: 0., y: 40. },
            generation: 3,
        }];
        let mut phase = InputPhase::Waiting;
        assert!(phase.ready(&[wheel(10.)]).is_none());
        phase = InputPhase::Presented(size, offsets.clone());
        let motion = WindowEvent::CursorMoved {
            device_id: winit::event::DeviceId::dummy(),
            position: winit::dpi::PhysicalPosition::new(8., 12.),
        };
        assert!(
            phase
                .ready(&[Task::Input(motion, Instant::now())])
                .is_none()
        );
        assert!(phase.ready(&[Task::LeaveFullscreen, wheel(10.)]).is_none());
        assert_eq!(phase.ready(&[wheel(10.)]), Some(size));
        assert_eq!(phase.take_scroll(false), Some(offsets));
        assert!(phase.ready(&[wheel(20.)]).is_none());
        assert_eq!(phase.take_scroll(true), None);
        assert!(matches!(phase, InputPhase::Waiting));
    }

    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    #[test]
    fn early_wheel_dispatch_preserves_frame_order_and_cancellation() {
        thread::Builder::new()
            .stack_size(16 << 20)
            .spawn(|| -> Result<()> {
                use oxreact_cli::{
                    html::compile_html_to_document_bin,
                    pack::{MimeSpec, PackBuilder},
                };
                use std::io::Write;
                let html = r#"<!doctype html><style>body{margin:0;height:1000px}</style>
            <script>window.order = [];
            addEventListener('wheel', e => {
              e.preventDefault();
              order.push([e.deltaY, e.isTrusted, e.defaultPrevented]);
              requestAnimationFrame(() => order.push(e.deltaY));
            }, {passive:false})</script>"#;
                let mut builder = PackBuilder::new();
                builder
                    .add_entry(
                        oxreact_types::pack::DOCUMENT_PATH,
                        MimeSpec::from_mime("application/octet-stream"),
                        compile_html_to_document_bin(html, "/index.html")
                            .unwrap()
                            .bytes,
                    )
                    .unwrap();
                let mut file = tempfile::tempfile().unwrap();
                file.write_all(&builder.build().unwrap()).unwrap();
                let size = Size::new(128, 96, 1.)?;
                let (mut document, mut scene) = Document::open_with(
                    Arc::new(Pack::open_file(file).map_err(message)?),
                    size,
                    |_| panic!("unexpected readback"),
                    |_| {},
                )?;
                let viewport = document.commit()?;
                scene.adopt(viewport, None)?;
                let mut phase = InputPhase::Presented(size, scene.presented());
                let services = std::cell::RefCell::new(Services::default());
                let sequence = document.doc.bridge().tick().sequence;
                let batch = Batch {
                    size,
                    tasks: vec![wheel(10.)],
                    recording: true,
                    tick: None,
                    scroll: phase.take_scroll(false),
                };
                assert!(process_batch(&mut document, batch, &services)?.is_none());
                assert_eq!(
                    document.doc.eval("JSON.stringify(order)")?,
                    "[[10,true,true]]"
                );
                assert_eq!(document.doc.bridge().tick().sequence, sequence);
                let vsync = Instant::now();
                let batch = Batch {
                    size,
                    tasks: vec![wheel(20.)],
                    recording: true,
                    tick: Some(Tick {
                        vsync,
                        interval: PERIOD,
                        lead: Duration::from_millis(2),
                        accessibility: false,
                    }),
                    scroll: phase.take_scroll(true),
                };
                let frame = process_batch(&mut document, batch, &services)?.unwrap();
                assert_eq!(frame.tick.sequence, sequence + 1);
                assert_eq!(frame.tick.vsync, vsync);
                assert_eq!(frame.samples.len(), 2);
                assert!(frame.samples[0].dispatched <= vsync);
                assert!(frame.samples[1].dispatched >= vsync);
                assert!(frame.samples.iter().all(|s| s.after_tick == sequence));
                scene.adopt(frame.tick.viewport, None)?;
                assert!(scene.presented().is_empty());
                assert_eq!(
                    document.doc.eval("JSON.stringify(order)")?,
                    "[[10,true,true],[20,true,true],10,20]"
                );
                document.finish(Ok(()))
            })
            .unwrap()
            .join()
            .unwrap()
            .unwrap();
    }

    #[test]
    fn window_shutdown_cancels_a_synchronous_read_before_joining() {
        let (reply, response) = mpsc::channel();
        let mut state = CanvasState::Reading(reply);
        state.close();
        assert!(response.try_recv().unwrap().is_err());
        assert!(matches!(state, CanvasState::Closed));
    }
}
