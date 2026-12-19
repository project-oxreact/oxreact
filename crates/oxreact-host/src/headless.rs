// SPDX-License-Identifier: MIT

mod idle;
use idle::{IdleFrame, IdleWait};

use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Instant,
};

use crate::overlay_control::OverlayControl;
use oxreact_compositor::HitSnapshots;
use oxreact_gpu::StaticRenderer;
use oxreact_js::{DocumentShutdown, document::DocumentTask};
use oxreact_types::{
    host::AppWindowId,
    native::{NativeDispatcher, WindowOp},
    render::{FrameId, Viewport, WindowFrameId},
};
use serde_json::json;

use crate::{
    HostError, ScreenshotRequest,
    canvas::ReadCanvas,
    clock::{DEFAULT_REFRESH, FrameClock, FrameWake},
    control::{self, Call, Reply, Request, Server},
    document::{
        HostRuntime, desktop_media, initialize_v8, join_scoped_document_thread, open_pack,
        request_document_stop, run_packed,
    },
    failure,
    ime::{CursorArea, Edit, ImeState},
    input::InputRouter,
    menu::{Activation, KeyDecisions, MenuSelection, MenuState},
    native::{NativeRuntime, RecordedWindow, WindowSink},
    pipeline::{self, RenderPipeline},
    screenshot_viewport,
    services::{
        ClipboardMode, FileDialogMode, FileDialogQueue, FullscreenMode, MemoryClipboard,
        RecordedFullscreen,
    },
};

/// Run an offscreen document and serve the opted-in local test-control socket.
pub fn run_headless_control(request: ScreenshotRequest, socket: &Path) -> Result<(), HostError> {
    run_headless_control_recorded(request, socket, None, false)
}

/// [`run_headless_control`], recording the journal and frames to `record` and
/// warning about forced layouts when asked.
pub fn run_headless_control_recorded(
    request: ScreenshotRequest,
    socket: &Path,
    record: Option<&Path>,
    forced_layout: bool,
) -> Result<(), HostError> {
    run_headless_with_inspector(request, socket, record, forced_layout, None)
}

pub(crate) fn run_headless_with_inspector(
    request: ScreenshotRequest,
    socket: &Path,
    record: Option<&Path>,
    forced_layout: bool,
    inspector: Option<&crate::inspector::Inspector>,
) -> Result<(), HostError> {
    crate::process_start();
    let viewport = screenshot_viewport(&request)?;
    let pack = Arc::new(open_pack(&request.input)?);
    let recorder = record
        .map(|path| crate::journal_tap::start(path, &pack))
        .transpose()?;
    let tap = recorder
        .clone()
        .map(|recorder| recorder as Arc<dyn oxreact_journal::JournalTap>);
    let label = crate::native::primary_label(crate::document::manifest(&pack)?.as_ref()).to_owned();
    initialize_v8();
    let overlays = Arc::new(oxreact_types::render::DebugOverlayState::new(
        request.debug_overlays,
    ));
    let (document, render, hits) =
        pipeline::connect_with(pipeline::StartupReplay::Disabled, Arc::clone(&overlays));
    let pending_canvas = document.pending_canvas();
    let shutdown = DocumentShutdown::default();
    let (tasks, document_tasks) = mpsc::channel();
    let media = desktop_media(None);
    #[cfg(target_os = "macos")]
    let media = {
        let mut media = media;
        if std::env::var("OXREACT_TEST_CLASSIC_SCROLLBARS").as_deref() == Ok("1") {
            media.scrollbars.theme = oxreact_types::engine::ScrollbarTheme::MacLegacy;
        }
        media
    };
    tasks
        .send(DocumentTask::Media(media))
        .map_err(|error| failure("ThreadError", error))?;
    let clipboard = MemoryClipboard::default();
    let service_clipboard = clipboard.clone();
    let (submit, events) = mpsc::channel();
    let inspected = inspector.is_some();
    let inspector = inspector
        .map(|service| {
            let pause = submit.clone();
            service.window(
                true,
                &label,
                &crate::document::document_location(&pack)?.0,
                &tasks,
                move |paused| {
                    let _ = pause.send(Event::DebuggerPaused(paused));
                },
            )
        })
        .transpose()?;
    let commit = submit.clone();
    let canvas = submit.clone();
    let budget = control::ReplyBudget::default();
    let document = document.with_canvas(budget.clone(), move |request| {
        canvas.send(Event::ReadCanvas(request)).is_ok()
    });
    let file_dialogs = FileDialogQueue::default();
    let service_file_dialogs = file_dialogs.clone();
    let fullscreen = RecordedFullscreen::default();
    let service_fullscreen = fullscreen.clone();
    let recorded_window = RecordedWindow::default();
    // Window operations are recorded, except the menu, which test control
    // reads and drives as a window's.
    let menu = Arc::new(Mutex::new(MenuState::default()));
    let window_sink: WindowSink = {
        let recorded = recorded_window.sink();
        let menu = Arc::clone(&menu);
        Arc::new(move |op| {
            if let WindowOp::SetMenu(value) = &op {
                lock(&menu).set(value.clone());
            }
            recorded(op)
        })
    };
    let native = request.native.clone();
    let exit_native = request.native.clone();
    let menu_native = request.native.clone();
    let menu_events = submit.clone();
    let signal = submit.clone();
    let (wake, demand) = FrameWake::pair(move || {
        let _ = signal.send(Event::Demand);
    });
    let overlays = OverlayControl::new(overlays, demand.clone());
    let gpu = pollster::block_on(StaticRenderer::headless_on(request.gpu_adapter))
        .map_err(|error| failure("GpuError", error))?;
    budget.allow_frames_of(gpu.submission_timeout());
    let floor = Arc::new(Mutex::new(Instant::now()));
    let document_clock = Arc::clone(&floor);
    let wake_tasks = tasks.clone();
    thread::scope(|scope| {
        let document_shutdown = shutdown.clone();
        let doc = thread::Builder::new()
            .name("oxreact-document".into())
            .spawn_scoped(scope, move || {
                if let Err(error) = run_packed(
                    pack,
                    (document_tasks, wake_tasks),
                    document,
                    HostRuntime {
                        #[cfg(target_os = "linux")]
                        menu_activate: None,
                        document: None,
                        test_control: true,
                        clipboard: ClipboardMode::Memory(service_clipboard),
                        file_dialogs: FileDialogMode::Queued(service_file_dialogs),
                        fullscreen: FullscreenMode::Recorded(service_fullscreen),
                        window: window_sink,
                        native: native.map(NativeRuntime::primary),
                        updater: None,
                        tap,
                        forced_layout,
                        inspector,
                    },
                    crate::document::DocumentControl {
                        frame_demand: demand,
                        shutdown: document_shutdown,
                    },
                    move || monotonic_now(&document_clock),
                    |_| {
                        let _ = commit.send(Event::Committed(Ok(())));
                    },
                ) {
                    let _ = commit.send(Event::Committed(Err(error)));
                }
            })
            .map_err(|error| failure("ThreadError", error))?;
        let mut session = Session {
            label,
            inspected,
            paused: false,
            quitting: false,
            frame_reply: None,
            viewport,
            hits,
            render,
            gpu,
            budget,
            tasks,
            events,
            pending_calls: VecDeque::new(),
            pending_menus: VecDeque::new(),
            clock: FrameClock::new(false),
            wake,
            now: Instant::now(),
            floor,
            input: InputRouter::default(),
            ime: ImeState::default(),
            clipboard,
            file_dialogs,
            fullscreen,
            menu,
            menu_events,
            key_decisions: None,
            native: menu_native,
            overlays,
        };
        let result = session.serve(socket, submit);
        let result = if session.quitting { Ok(()) } else { result };
        request_document_stop(&shutdown, &session.tasks, &pending_canvas);
        let document = join_scoped_document_thread(doc);
        drop(session);
        // The document thread is done producing; end the file before the
        // process can exit, so a clean quit leaves a complete recording.
        if let Some(recorder) = &recorder
            && let Err(error) = recorder.finish()
        {
            eprintln!("oxreact: the journal recording failed: {error}");
        }
        if let Some(native) = &exit_native {
            native.detach();
            native.exit();
        }
        result.and(document)
    })
}

fn lock(menu: &Mutex<MenuState>) -> std::sync::MutexGuard<'_, MenuState> {
    menu.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn debugger_paused() -> HostError {
    failure("ControlError", "the debugger paused this document")
}

enum Event {
    Call(Call),
    Menu(MenuSelection),
    DebuggerPaused(bool),
    Demand,
    Committed(Result<(), HostError>),
    ReadCanvas(ReadCanvas),
}

struct Session {
    label: String,
    inspected: bool,
    paused: bool,
    quitting: bool,
    frame_reply: Option<mpsc::Sender<Reply>>,
    viewport: Viewport,
    hits: Arc<HitSnapshots>,
    render: RenderPipeline,
    gpu: StaticRenderer,
    /// How long test control and canvas readbacks wait on this session,
    /// raised for a software adapter's frames.
    budget: control::ReplyBudget,
    tasks: mpsc::Sender<DocumentTask>,
    events: mpsc::Receiver<Event>,
    pending_calls: VecDeque<Call>,
    pending_menus: VecDeque<MenuSelection>,
    clock: FrameClock,
    wake: FrameWake,
    now: Instant,
    floor: Arc<Mutex<Instant>>,
    input: InputRouter,
    ime: ImeState,
    clipboard: MemoryClipboard,
    file_dialogs: FileDialogQueue,
    fullscreen: RecordedFullscreen,
    menu: Arc<Mutex<MenuState>>,
    menu_events: mpsc::Sender<Event>,
    key_decisions: Option<KeyDecisions<MenuSelection>>,
    native: Option<Arc<dyn NativeDispatcher>>,
    overlays: OverlayControl,
}

impl Session {
    fn select_menu_item(&mut self, selection: MenuSelection) -> bool {
        let action = lock(&self.menu).resolve(&selection);
        action.is_none_or(|action| self.activate(action))
    }

    /// Run a menu item. Returns false when it closed the app.
    fn activate(&mut self, activation: Activation) -> bool {
        match activation {
            Activation::Command(id) => {
                if let Some(native) = &self.native {
                    native.menu(&id);
                }
                let _ = self.tasks.send(DocumentTask::Menu(id));
                true
            }
            Activation::Edit(command) => {
                let _ = self.tasks.send(DocumentTask::MenuEdit(command));
                true
            }
            Activation::About(_) => true,
            Activation::Close | Activation::Quit => self.native.as_ref().is_some_and(|native| {
                native.close_requested() == oxreact_types::native::CloseRequest::Prevent
            }),
        }
    }

    fn serve(&mut self, path: &Path, submit: mpsc::Sender<Event>) -> Result<(), HostError> {
        if !self.inspected {
            self.advance()?;
        }
        // Input replies wait for a rendered frame, and a request can queue
        // behind one; the budget allows for a software adapter's frames.
        let _server = Server::start(path, self.budget.clone(), move |call| {
            submit.send(Event::Call(call)).is_ok()
        })
        .map_err(|error| failure("ControlError", error))?;
        let result = self.serve_calls();
        // Answer what is still queued with the error that ended the session,
        // while the server still runs and its clients still wait, so they
        // hear the cause rather than a closed channel.
        if let Err(error) = &result {
            self.fail_waiting(error);
        }
        result
    }

    fn fail_waiting(&mut self, error: &HostError) {
        if let Some(reply) = self.frame_reply.take() {
            control::send(reply, Err(error.clone()));
        }
        for call in self.pending_calls.drain(..) {
            control::send(call.reply, Err(error.clone()));
        }
        while let Ok(event) = self.events.try_recv() {
            if let Event::Call(call) = event {
                control::send(call.reply, Err(error.clone()));
            }
        }
    }

    fn serve_calls(&mut self) -> Result<(), HostError> {
        if self.inspected {
            self.advance()?;
        }
        // Measure idle from receipt, including time spent queued behind a frame.
        let idle_timeout = self.gpu.submission_timeout();
        while !self.quitting {
            self.frame_reply = None;
            let event = if let Some(activation) = self.pending_menus.pop_front() {
                Ok(Event::Menu(activation))
            } else if let Some(call) = self.pending_calls.pop_front() {
                Ok(Event::Call(call))
            } else if !self.paused && self.wake.requested() {
                self.events.recv_timeout(DEFAULT_REFRESH)
            } else {
                self.events
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
            };
            let Call {
                request,
                window_id,
                reply,
                received_at,
            } = match event {
                Ok(Event::Call(call)) if self.paused => {
                    self.paused_call(call);
                    continue;
                }
                Ok(Event::Call(call)) => call,
                Ok(Event::Menu(activation)) => {
                    if !self.select_menu_item(activation) {
                        break;
                    }
                    continue;
                }
                Ok(Event::DebuggerPaused(paused)) => {
                    self.paused = paused;
                    continue;
                }
                Ok(Event::Demand) => continue,
                Ok(Event::Committed(result)) => {
                    result?;
                    continue;
                }
                Ok(Event::ReadCanvas(request)) => {
                    self.render
                        .read_canvas(&mut self.gpu, request, Some(&self.tasks));
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.advance()?;
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            if window_id.is_some_and(|id| id != AppWindowId::PRIMARY) {
                control::send(reply, Err(failure("ControlError", "unknown windowId")));
                continue;
            }
            if self.inspected {
                self.frame_reply = Some(reply.clone());
            }
            if !matches!(&request, Request::Ime(_))
                && let Some(edit) = self.ime.flush()
                && let Err(error) = self.dispatch_ime(edit)
            {
                control::send(reply, Err(error.clone()));
                return Err(error);
            }
            match request {
                Request::CrashSignal {} => {
                    control::send(reply, crate::crash_monitor::forced_fault())
                }
                Request::CrashPanic { thread } => {
                    let result = crate::crash::inject(thread, &self.tasks);
                    control::send(reply, result);
                }
                Request::ClipboardRead {} => {
                    control::send(reply, Ok(control::clipboard_read(&self.clipboard)));
                }
                Request::ClipboardWrite { items } => {
                    let result = control::clipboard_write(items, &self.clipboard);
                    control::send(reply, Ok(result));
                }
                Request::FileDialogQueue { kind, path } => {
                    let result = control::file_dialog_queue(kind, path, &self.file_dialogs);
                    control::send(reply, Ok(result));
                }
                Request::Fullscreen {} => {
                    control::send(reply, Ok(control::fullscreen(&self.fullscreen)));
                }
                Request::LeaveFullscreen {} => {
                    let result = control::leave_fullscreen(&self.fullscreen, &self.tasks);
                    control::send(reply, result);
                }
                Request::Resize { width, height } => {
                    let result = control::resize_viewport(width, height, self.viewport.scale)
                        .and_then(|mut next| {
                            next.epoch = self.viewport.epoch.saturating_add(1);
                            self.viewport = next;
                            self.advance()
                                .map(|_| json!({"width":width,"height":height}))
                        });
                    control::send(reply, result);
                }
                Request::SetMinimized { .. } => {
                    control::send(reply, Err(failure("ControlError", "no window to minimize")));
                }
                Request::MenuGet { presentation } => {
                    let view = control::menu_view(&lock(&self.menu), presentation);
                    control::send(reply, Ok(view));
                }
                Request::MenuSelect { path, generation } => {
                    let item =
                        control::menu_selection(&lock(&self.menu), &path, generation.as_deref());
                    let Some(item) = item else {
                        control::send(
                            reply,
                            Err(failure("ControlError", "no enabled menu item at that path")),
                        );
                        continue;
                    };
                    let keep_open = self.select_menu_item(item);
                    control::send(reply, Ok(json!({"ok":true})));
                    if !keep_open {
                        break;
                    }
                }
                Request::MenuActivate { id } => {
                    let activation = lock(&self.menu).command(&id);
                    match activation {
                        Some(activation) => {
                            self.select_menu_item(activation);
                            control::send(reply, Ok(json!({ "ok": true })));
                        }
                        None => control::send(
                            reply,
                            Err(failure(
                                "ControlError",
                                format!("the menu has no enabled command {id:?}"),
                            )),
                        ),
                    }
                }
                Request::Ime(input) => {
                    let result = self.control_ime(input, monotonic_now(&self.floor));
                    control::send(reply, result);
                }
                Request::Drop(args) => {
                    let result = crate::drop::control_drop_input(&args).and_then(|drop| {
                        let snapshot = self.hits.latest();
                        let task = self.input.drop_task(
                            drop,
                            monotonic_now(&self.floor),
                            self.viewport,
                            snapshot.as_deref(),
                        );
                        self.render
                            .dispatch_input(
                                &self.tasks,
                                task,
                                self.input.mouse_position(),
                                snapshot,
                                None,
                            )
                            .and_then(|()| self.advance().map(|_| json!({ "ok": true })))
                    });
                    control::send(reply, result);
                }
                Request::MemorySample {} => control::memory_sample(&self.gpu, &self.tasks, reply),
                Request::WindowList {} => control::send(reply, Ok(self.window_list())),
                Request::Overlays { names } => {
                    control::send(reply, control::overlays(&self.overlays, names.as_deref()));
                }
                Request::OpenWindow { .. } => {
                    control::send(
                        reply,
                        Err(failure(
                            "NotSupportedError",
                            "headless runs have one document",
                        )),
                    );
                }
                Request::CloseWindow {} => {
                    let closed = !self.activate(Activation::Close);
                    control::send(reply, Ok(json!({ "closed": closed })));
                    if closed {
                        break;
                    }
                }
                Request::Quit {} => {
                    control::send(reply, Ok(json!({ "ok": true })));
                    break;
                }
                Request::AccessibilityDump(_)
                | Request::Eval { .. }
                | Request::QueryRect { .. } => {
                    control::dom_task(request, &self.tasks, reply);
                }
                Request::Screenshot { path } => match self.screenshot(path) {
                    Ok(image) => {
                        let _ = reply.send(image);
                    }
                    Err(error) => control::send(reply, Err(error)),
                },
                Request::WaitIdle { frames } => {
                    let result = self
                        .wait_idle(frames, received_at + idle_timeout)
                        .map(|frame| json!({ "frameId": frame.0 }));
                    control::send(reply, result);
                }
                Request::NextPresented(_) => {
                    let result = self.next_presented(received_at);
                    control::send(reply, result);
                }
                Request::Pointer(_) | Request::Key(_) | Request::Wheel(_) => {
                    let snapshot = self.hits.latest();
                    let task = self.input.synthetic(
                        request,
                        monotonic_now(&self.floor),
                        self.viewport,
                        snapshot.as_deref(),
                    );
                    let decision = self.key_decision(&task);
                    let result = self
                        .render
                        .dispatch_input(
                            &self.tasks,
                            task,
                            self.input.mouse_position(),
                            snapshot,
                            decision,
                        )
                        .and_then(|()| self.advance().map(|_| json!({ "ok": true })));
                    control::send(reply, result);
                }
            }
        }
        Ok(())
    }

    // While the document is stopped, keep lifecycle requests independent of
    // its task queue. A request needing JS or a new frame can be retried on resume.
    fn paused_call(&mut self, call: Call) {
        let result = if call.window_id.is_some_and(|id| id != AppWindowId::PRIMARY) {
            Err(failure("ControlError", "unknown windowId"))
        } else {
            match call.request {
                Request::Quit {} => {
                    self.quitting = true;
                    Ok(json!({"ok": true}))
                }
                Request::CloseWindow {} => {
                    self.quitting = !self.activate(Activation::Close);
                    Ok(json!({"closed": self.quitting}))
                }
                Request::WindowList {} => Ok(self.window_list()),
                _ => Err(debugger_paused()),
            }
        };
        control::send(call.reply, result);
    }

    fn window_list(&self) -> serde_json::Value {
        json!({"windows": [{"windowId": AppWindowId::PRIMARY.to_string(), "label": self.label,
            "focused": true, "ready": self.render.current().is_some()}]})
    }

    fn key_decision(
        &mut self,
        task: &oxreact_types::host::InputTask,
    ) -> Option<
        mpsc::Sender<
            Result<oxreact_js::document::InputResult, oxreact_js::document::DocumentError>,
        >,
    > {
        let activation = lock(&self.menu).accelerator(task)?;
        let events = self.menu_events.clone();
        let decisions = self.key_decisions.get_or_insert_with(|| {
            KeyDecisions::start(move |activation| events.send(Event::Menu(activation)).is_ok())
        });
        Some(decisions.watch(activation))
    }

    fn next_presented(&mut self, after: Instant) -> Result<serde_json::Value, HostError> {
        // A frame driven by demand can finish while the socket call is in the queue.
        let frame = if let Some(frame) = self.render.current().filter(|frame| {
            frame
                .publication
                .is_some_and(|publication| publication.committed > after)
        }) {
            self.gpu
                .render_cached_rgba(frame)
                .map_err(|error| failure("GpuError", error))?;
            frame.id
        } else {
            self.advance_frame(true)?.0
        };
        Ok(control::presented(
            WindowFrameId {
                window: AppWindowId::PRIMARY,
                frame,
            },
            Instant::now(),
        ))
    }

    fn advance(&mut self) -> Result<(FrameId, IdleFrame), HostError> {
        self.advance_frame(false)
    }

    fn advance_frame(&mut self, read_back: bool) -> Result<(FrameId, IdleFrame), HostError> {
        self.render.input.poll();
        let vsync = self.now.max(Instant::now());
        *self.floor.lock().unwrap() = vsync;
        let tick = self.clock.tick(vsync, self.viewport);
        self.now = vsync + DEFAULT_REFRESH;
        self.wake.begin_tick();
        self.tasks
            .send(DocumentTask::Frame(tick))
            .map_err(|_| failure("DocumentError", "document thread closed"))?;
        let mut deadline = Instant::now() + control::REQUEST_TIMEOUT;
        loop {
            let event = if self.paused {
                self.events
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected)
            } else {
                self.events
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            }
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => failure(
                    "DocumentError",
                    format!(
                        "timed out after {} s waiting for the document to commit a frame",
                        control::REQUEST_TIMEOUT.as_secs()
                    ),
                ),
                mpsc::RecvTimeoutError::Disconnected => failure(
                    "DocumentError",
                    "the document closed before it committed a frame",
                ),
            })?;
            match event {
                Event::Committed(result) => {
                    result?;
                    break;
                }
                Event::ReadCanvas(request) => {
                    // The bound is on the document's own time. A readback it
                    // asked for runs here, as long as a frame on a software
                    // adapter, and does not count against it.
                    let started = Instant::now();
                    self.render
                        .read_canvas(&mut self.gpu, request, Some(&self.tasks));
                    deadline += started.elapsed();
                }
                Event::Call(call) if self.inspected && matches!(call.request, Request::Quit {}) => {
                    self.paused_call(call);
                }
                Event::Call(call) if self.paused => self.paused_call(call),
                Event::Call(call) => self.pending_calls.push_back(call),
                Event::Menu(activation) => self.pending_menus.push_back(activation),
                Event::DebuggerPaused(paused) => {
                    self.paused = paused;
                    if paused {
                        if let Some(reply) = self.frame_reply.take() {
                            control::send(reply, Err(debugger_paused()));
                        }
                        while let Some(call) = self.pending_calls.pop_front() {
                            self.paused_call(call);
                        }
                    } else {
                        deadline = Instant::now() + control::REQUEST_TIMEOUT;
                    }
                }
                Event::Demand => {}
            }
            if self.quitting {
                return Err(failure("ControlError", "session closed"));
            }
        }
        let latched = self
            .render
            .adopt(&mut self.gpu, tick, false)?
            .ok_or_else(|| failure("PaintError", "expected a headless frame"))?;
        let frame = latched.frame;
        let animating = latched.animating;
        let scene_changed = latched.changed || latched.repaints.is_none();
        let id = frame.id;
        let ime_area = frame
            .frame
            .window_ime_area()
            .and_then(|rect| CursorArea::new(rect, frame.viewport.scale));
        let scene = self
            .gpu
            .render_cached(frame)
            .map_err(|error| failure("GpuError", error))?;
        pipeline::deliver_canvas_losses(&mut self.gpu, &self.tasks);
        if read_back {
            self.gpu
                .read_scene_rgba(&scene)
                .map_err(|error| failure("GpuError", error))?;
        }
        if ime_area != self.ime.area
            && let Some(edit) = self.ime.set_area(ime_area, monotonic_now(&self.floor))
        {
            self.dispatch_ime(edit)?;
        }
        let presented =
            self.render
                .mark_presented(tick.sequence, monotonic_now(&self.floor), &self.tasks)?;
        crate::crash_monitor::after_first_frame();
        let wheel_scrolled = self.render.input.poll();
        let status = IdleFrame {
            wheel_scrolled,
            input_pending: self.render.input.pending(),
            scrolled: presented.scrolled,
            boundary_updated: presented.boundary_updated,
            animating,
            scene_changed,
            demand: self.wake.pending_reasons(),
        };
        if status.needs_tick() {
            self.wake.require_tick();
        }
        Ok((id, status))
    }

    fn wait_idle(&mut self, frames: u32, deadline: Instant) -> Result<FrameId, HostError> {
        let mut wait = IdleWait::default();
        let mut last = self.render.current().unwrap().id;
        while wait.consecutive < frames {
            if Instant::now() >= deadline {
                return Err(failure("ControlError", wait.timeout(frames)));
            }
            let (frame, status) = self.advance()?;
            last = frame;
            wait.observe(status);
        }
        Ok(last)
    }

    fn screenshot(&mut self, path: Option<std::path::PathBuf>) -> Result<Reply, HostError> {
        let frame = self
            .render
            .current()
            .ok_or_else(|| failure("PaintError", "no presented headless frame"))?;
        let rgba = self
            .gpu
            .render_rgba(frame)
            .map_err(|error| failure("GpuError", error))?;
        Ok(Reply::Screenshot {
            size: frame.viewport.device,
            rgba,
            path,
        })
    }

    fn control_ime(
        &mut self,
        input: control::ImeInput,
        time: Instant,
    ) -> Result<serde_json::Value, HostError> {
        let edits = self.ime.control_event(input.into_event(), time);
        for edit in edits.into_iter().flatten() {
            self.dispatch_ime(edit)?;
        }
        Ok(json!({ "ok": true }))
    }

    fn dispatch_ime(&mut self, edit: Edit) -> Result<(), HostError> {
        let task = self.input.ime(edit);
        self.render
            .dispatch_input(&self.tasks, task, None, None, None)
    }
}

fn monotonic_now(floor: &Mutex<Instant>) -> Instant {
    Instant::now().max(*floor.lock().unwrap())
}
