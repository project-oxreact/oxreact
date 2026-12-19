// SPDX-License-Identifier: MIT

#[cfg(all(feature = "developer-tools", target_os = "linux"))]
mod automation;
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
    dpi::{LogicalPosition, LogicalSize},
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

struct Tick {
    vsync: Instant,
    interval: Duration,
    lead: Duration,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    recording: bool,
    size: Size,
    tasks: Vec<Task>,
    scroll: Vec<ScrollOffset>,
    accessibility: bool,
}

struct Frame {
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

fn render_document(
    document: &mut Document,
    tick: Tick,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))] services: &std::cell::RefCell<
        Services,
    >,
) -> Result<Frame> {
    document.sync_scroll(&tick.scroll)?;
    document.resize(tick.size)?;
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    let mut waits = vec![];
    for task in tick.tasks {
        match task {
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            Task::Control(call) => {
                document.input.received = tick.recording.then_some(call.received);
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
                    document.input.received = tick.recording.then_some(_received);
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
                    .window(&document.doc, event, tick.size.scale)?;
            }
            Task::LeaveFullscreen => document.doc.fullscreen_changed(false)?,
            Task::Action(action) => document.input.action(&document.doc, action)?,
        }
    }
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
    Ok(Frame {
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
    fn start(
        pack: Arc<Pack>,
        size: Size,
        proxy: EventLoopProxy<Event>,
        #[cfg(all(feature = "developer-tools", target_os = "linux"))] controlled: bool,
    ) -> Result<Self> {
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
                #[cfg(not(all(feature = "developer-tools", target_os = "linux")))]
                let controlled = false;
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
                        for tick in receiver {
                            let frame = render_document(
                                &mut document,
                                tick,
                                #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                                &services,
                            )?;
                            drop(bootstrap.take());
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
    scroll: Vec<ScrollOffset>,
    accessibility: bool,
    wake: Option<Instant>,
}

fn viewport(
    window: &Window,
    zoom: f64,
    #[cfg(all(feature = "developer-tools", target_os = "linux"))] automation: &Automation,
) -> Result<Size> {
    let scale = window.scale_factor();
    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
    let scale = automation.scale.unwrap_or(scale);
    let scale = scale * zoom;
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
        #[cfg(all(feature = "developer-tools", target_os = "linux"))] mut automation: Automation,
    ) -> Result<Self> {
        let window = {
            let _span = oxreact_gpu::StartupSpan::new("create-window");
            Arc::new(events.create_window(attributes).map_err(message)?)
        };
        let adapter = Adapter::with_event_loop_proxy(events, &window, proxy.clone());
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
        let worker = Worker::start(
            pack,
            viewport(
                &window,
                1.,
                #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                &automation,
            )?,
            proxy,
            #[cfg(all(feature = "developer-tools", target_os = "linux"))]
            controlled,
        )?;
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
            scroll: vec![],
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
        self.worker
            .sender
            .send(Tick {
                vsync,
                interval,
                lead,
                #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                recording: self.automation.recording(),
                size: viewport(
                    &self.window,
                    self.zoom,
                    #[cfg(all(feature = "developer-tools", target_os = "linux"))]
                    &self.automation,
                )?,
                tasks: std::mem::take(&mut self.tasks),
                scroll: std::mem::take(&mut self.scroll),
                accessibility: self.accessibility,
            })
            .map_err(|_| "document thread closed".into())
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
            self.scroll = scene.presented();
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
        if self.dirty || !self.scroll.is_empty() || !self.tasks.is_empty() {
            self.window.request_redraw();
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
                native.window.request_redraw();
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

    #[test]
    fn window_shutdown_cancels_a_synchronous_read_before_joining() {
        let (reply, response) = mpsc::channel();
        let mut state = CanvasState::Reading(reply);
        state.close();
        assert!(response.try_recv().unwrap().is_err());
        assert!(matches!(state, CanvasState::Closed));
    }
}
