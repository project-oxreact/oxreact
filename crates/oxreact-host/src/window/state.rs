// SPDX-License-Identifier: MIT

use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use oxreact_js::document::{DocumentError, DocumentTask, InputResult};
use oxreact_types::{
    Point,
    host::{DropInput, HostValue, Input, InputTask, WindowVisibility, WindowVisibilityUpdate},
    native::{CloseRequest, ShellError, ShellValue, WindowOp},
};
use serde_json::json;
use winit::{
    dpi::PhysicalSize,
    event::{ElementState, Ime, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::ModifiersState,
    window::{Fullscreen, Window},
};

#[cfg(target_os = "macos")]
use super::macos_window_action;
use super::{
    Capture, Command, ControlStores, Event, PresentationProbe, Threads, ViewportState,
    WindowAction, WindowProxy, WindowUpdate, refresh_interval,
};
use crate::{
    HostError,
    control::{self, Call, Request},
    document::desktop_media,
    failure,
    fullscreen::FullscreenTracker,
    ime::{CursorArea, Edit, ImeState},
    input::InputRouter,
    menu::{Activation, KeyDecisions, MenuSelection, MenuState},
    native::NativeRuntime,
};

/// How often the host samples the cursor while OS files hover a window.
const DROP_POLL: Duration = Duration::from_millis(16);

/// The window owns its title. The document needs a copy only when producing
/// a native tree or answering a one-shot accessibility dump.
struct WindowTitle {
    value: String,
    sent_to_document: bool,
}

impl WindowTitle {
    fn new(value: String) -> Self {
        Self {
            value,
            sent_to_document: false,
        }
    }

    fn set(&mut self, title: String, active: bool, tasks: &mpsc::Sender<DocumentTask>) {
        if self.value != title {
            self.value = title;
            self.sent_to_document = false;
        }
        if active {
            self.sync(tasks);
        }
    }

    fn sync(&mut self, tasks: &mpsc::Sender<DocumentTask>) {
        if !self.sent_to_document {
            self.sent_to_document = tasks
                .send(DocumentTask::WindowTitle(self.value.clone()))
                .is_ok();
        }
    }
}

#[derive(Default)]
struct VisibilityReporter {
    last: WindowVisibilityUpdate,
    // Wayland cannot report minimization. Only a host request sets this
    // fallback, and regaining focus proves the window is visible again.
    minimize_requested: bool,
}

impl VisibilityReporter {
    fn report(
        &mut self,
        shown: bool,
        hidden: Option<bool>,
        occluded: bool,
        tasks: &mpsc::Sender<DocumentTask>,
        commands: &mpsc::Sender<Command>,
    ) {
        if !shown {
            return;
        }
        let visibility = if hidden.unwrap_or(self.minimize_requested) {
            WindowVisibility::Hidden
        } else if occluded {
            WindowVisibility::Occluded
        } else {
            WindowVisibility::Visible
        };
        if let Some(update) = self.last.observe(visibility) {
            let _ = tasks.send(DocumentTask::WindowVisibility(update));
            let _ = commands.send(Command::WindowVisibility(update));
        }
    }
}

pub(super) struct WindowState {
    #[cfg(windows)]
    pub(super) native_menu: Option<super::win32_menu::AttachedMenu>,
    lease: Option<super::context::Lease>,
    title: WindowTitle,
    accessibility: Option<super::accessibility::WindowAdapter>,
    pub(super) window: Arc<Window>,
    pub(super) threads: Threads,
    proxy: WindowProxy,
    native: Option<NativeRuntime>,
    stores: ControlStores,
    pub(super) menu: MenuState,
    /// Waits for the page's verdict on menu and window shortcuts.
    key_decisions: Option<KeyDecisions<WindowAction>>,
    input: InputRouter,
    drop: crate::drop::DropTracker,
    ime: ImeState,
    control_ime_pending: bool,
    fullscreen: FullscreenTracker,
    viewport: ViewportState,
    window_state: crate::window_state::Tracker,
    /// Page zoom, applied on top of the window's scale factor.
    zoom: f64,
    pub(super) focused: bool,
    /// The (focused, visible) state the page last heard about.
    reported_window_state: Option<(bool, bool)>,
    visibility: VisibilityReporter,
    redraw_at: Option<Instant>,
    #[cfg(windows)]
    commit_deadline: Option<Instant>,
    occluded: bool,
    pub(super) shown: bool,
    modifiers: ModifiersState,
    /// The digits whose press was the overlay chord, so their releases are kept
    /// from the page too.
    chord_keys: crate::overlay_control::ChordKeys,
}

impl WindowState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        window: Arc<Window>,
        accessibility: super::accessibility::WindowAdapter,
        title: String,
        threads: Threads,
        proxy: WindowProxy,
        native: Option<NativeRuntime>,
        stores: ControlStores,
        lease: super::context::Lease,
        window_state: crate::window_state::Tracker,
    ) -> Self {
        let size = window.inner_size();
        let scale = window.scale_factor();
        let mut state = Self {
            #[cfg(windows)]
            native_menu: None,
            lease: Some(lease),
            title: WindowTitle::new(title),
            accessibility: Some(accessibility),
            window,
            threads,
            proxy,
            native,
            stores,
            menu: MenuState::default(),
            key_decisions: None,
            input: InputRouter::default(),
            drop: crate::drop::DropTracker::default(),
            ime: ImeState::default(),
            control_ime_pending: false,
            fullscreen: FullscreenTracker::default(),
            viewport: ViewportState::default(),
            window_state,
            zoom: 1.0,
            focused: true,
            reported_window_state: Some((true, true)),
            visibility: VisibilityReporter::default(),
            redraw_at: None,
            #[cfg(windows)]
            commit_deadline: None,
            occluded: false,
            shown: false,
            modifiers: ModifiersState::empty(),
            chord_keys: Default::default(),
        };
        if cfg!(target_os = "macos") {
            state.start_key_decisions();
        }
        state.resize(size, scale);
        state
    }

    pub(super) fn label(&self) -> &str {
        self.proxy.document.context.label()
    }

    pub(super) fn title(&self) -> &str {
        &self.title.value
    }

    pub(super) fn emit(&self, event: &str, payload: &str) {
        if let Some(lease) = &self.lease {
            lease.handle.emit(event, payload);
        }
    }

    fn resize(&mut self, size: PhysicalSize<u32>, scale: f64) {
        if let Some(command) = self.viewport.update(size, scale * self.zoom) {
            self.send(command);
        }
        if let Some(fullscreen) = self.fullscreen.observe(self.window.fullscreen().is_some()) {
            let _ = self
                .threads
                .tasks
                .send(DocumentTask::FullscreenChanged { fullscreen });
        }
        self.window_state
            .observe(&self.window, Instant::now(), true);
    }

    /// Applies a document fullscreen request on the event-loop thread, then
    /// replies; the resize arrives as the usual viewport task.
    fn set_fullscreen(&mut self, id: u32, enter: bool) {
        self.window
            .set_fullscreen(enter.then_some(Fullscreen::Borderless(None)));
        self.fullscreen.request(enter);
        self.window_state
            .observe(&self.window, Instant::now(), true);
        let _ = self.threads.tasks.send(DocumentTask::HostReply {
            request: id,
            result: Ok(HostValue::Done),
        });
    }

    fn report_visibility(&mut self, minimized: Option<bool>) {
        #[cfg(target_os = "macos")]
        let hidden = minimized.map(|minimized| {
            minimized
                || self.window.is_visible() == Some(false)
                || objc2::MainThreadMarker::new().is_some_and(|main| {
                    objc2_app_kit::NSApplication::sharedApplication(main).isHidden()
                })
        });
        #[cfg(not(target_os = "macos"))]
        let hidden = minimized;
        self.visibility.report(
            self.shown,
            hidden,
            self.occluded,
            &self.threads.tasks,
            &self.threads.commands,
        );
    }

    fn set_minimized(&mut self, minimized: bool) {
        self.window.set_minimized(minimized);
        if minimized {
            self.visibility.minimize_requested = true;
        }
        self.report_visibility(self.window.is_minimized());
    }

    /// Tell the page about window focus and visibility once either changes.
    fn report_window_state(&mut self) {
        // The document accepts only media preferences before its first tick.
        // AppKit can send focus changes as soon as the window is created.
        if !self.shown {
            return;
        }
        let minimized = self.window.is_minimized();
        self.report_visibility(minimized);
        let minimized = cfg!(windows) && minimized == Some(true);
        let state = (self.focused, !self.occluded && !minimized);
        if self.reported_window_state == Some(state) {
            return;
        }
        self.reported_window_state = Some(state);
        let _ = self.threads.tasks.send(DocumentTask::WindowState {
            focused: state.0,
            visible: state.1,
        });
    }

    /// A page or module window operation, on the event-loop thread.
    pub(super) fn window_op(&mut self, events: &ActiveEventLoop, op: WindowOp) {
        match op {
            WindowOp::Focus => self.focus(),
            WindowOp::SetTitle(title) => {
                self.window.set_title(&title);
                let active = self
                    .accessibility
                    .as_ref()
                    .is_some_and(|adapter| adapter.is_active());
                self.title.set(title, active, &self.threads.tasks);
            }
            WindowOp::SetZoom(zoom) => {
                // Browsers clamp zoom to 25%..500%.
                self.zoom = zoom.clamp(0.25, 5.0);
                self.resize(self.window.inner_size(), self.window.scale_factor());
            }
            WindowOp::RequestClose | WindowOp::Close => unreachable!("handled by the app"),
            WindowOp::Exit(code) => {
                self.save_state_now();
                crate::request_exit_code(code);
                events.exit();
            }
            WindowOp::Relaunch => unreachable!("handled by the app"),
            WindowOp::SetMenu(menu) => {
                if menu.is_some() {
                    self.start_key_decisions();
                }
                self.menu.set(menu);
                #[cfg(target_os = "linux")]
                self.publish_menu();
                #[cfg(windows)]
                {
                    self.native_menu.take();
                    if self.menu.model().is_some() {
                        match super::win32_menu::AttachedMenu::new(self.window.clone(), &self.menu)
                        {
                            Ok(menu) => self.native_menu = Some(menu),
                            Err(error) => eprintln!(
                                "oxreact-runtime: could not install the window menu: {error}"
                            ),
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn publish_menu(&self) {
        let _ = self
            .threads
            .tasks
            .send(DocumentTask::WindowMenu(self.menu.presentation()));
    }

    fn start_key_decisions(&mut self) {
        self.key_decisions.get_or_insert_with(|| {
            let proxy = self.proxy.clone();
            KeyDecisions::start(move |action| proxy.send(WindowUpdate::Shortcut(action)))
        });
    }

    /// The decision channel for a key that matches a menu or window shortcut.
    fn key_decision(
        &self,
        task: &InputTask,
    ) -> Option<mpsc::Sender<Result<InputResult, DocumentError>>> {
        let action = self.menu.accelerator(task).map(WindowAction::Menu);
        #[cfg(target_os = "macos")]
        let action = action.or_else(|| macos_window_action(task));
        Some(self.key_decisions.as_ref()?.watch(action?))
    }

    pub(super) fn select_menu_item(&mut self, selection: MenuSelection) {
        if let Some(activation) = self.menu.resolve(&selection) {
            #[cfg(target_os = "macos")]
            if let Some(checked) = self.menu.checked(&selection) {
                let _ = self.proxy.events.send_event(Event::MenuChecked(
                    self.proxy.address,
                    selection,
                    checked,
                ));
            }
            #[cfg(windows)]
            if let Some(menu) = &self.native_menu
                && let Some(value) = self.menu.checked(&selection)
            {
                menu.set_checked(&selection, value);
            }
            #[cfg(target_os = "linux")]
            if self.menu.checked(&selection).is_some() {
                self.publish_menu();
            }
            self.activate(activation);
        }
    }

    pub(super) fn shell_event(&self, event: oxreact_types::native::ShellEvent) {
        if let Some(native) = &self.native {
            native.dispatcher.shell_event(&event);
        }
    }
    pub(super) fn tray_action(&mut self, action: crate::shell::tray::Delivery) {
        match action {
            crate::shell::tray::Delivery::Role(action) => self.activate(action),
            crate::shell::tray::Delivery::Event(event) => {
                self.shell_event(oxreact_types::native::ShellEvent::Tray(event));
            }
        }
    }
    /// Run a menu item: commands go to the modules and the page.
    fn activate(&mut self, activation: Activation) {
        match activation {
            Activation::Command(id) => {
                if let Some(native) = &self.native {
                    native.dispatcher.menu(&id);
                }
                let _ = self.threads.tasks.send(DocumentTask::Menu(id));
            }
            Activation::Edit(command) => {
                let _ = self.threads.tasks.send(DocumentTask::MenuEdit(command));
            }
            Activation::About(info) => {
                let title = info.name.unwrap_or_else(|| self.title.value.clone());
                let details = [info.version, info.comments, info.copyright, info.website]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("\n");
                std::thread::spawn(move || {
                    rfd::MessageDialog::new()
                        .set_title(title)
                        .set_description(details)
                        .show();
                });
            }
            Activation::Close => self.request_close(),
            Activation::Quit => {
                let _ = self
                    .proxy
                    .events
                    .send_event(Event::RequestQuit(self.proxy.address));
            }
        }
    }

    /// The user asked to close the window; native modules may keep it open.
    fn request_close(&self) {
        let _ = self
            .proxy
            .events
            .send_event(Event::RequestClose(self.proxy.address));
    }

    pub(super) fn allows_close(&self) -> bool {
        self.native
            .as_ref()
            .is_none_or(|native| native.dispatcher.close_requested() == CloseRequest::Allow)
    }

    pub(super) fn detach_window_services(&mut self) {
        self.accessibility.take();
        #[cfg(windows)]
        self.native_menu.take();
        self.lease.take();
        if let Some(native) = self.native.take() {
            native.dispatcher.detach();
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn address(&self) -> super::WindowAddress {
        self.proxy.address
    }

    pub(super) fn focus(&self) {
        self.window.focus_window();
    }

    /// Flush this window's state before it retires or the app exits.
    pub(super) fn save_state_now(&mut self) {
        let _ = self.window_state.save_now(&self.window);
    }

    pub(super) fn save_state_request(&mut self) -> Result<ShellValue, ShellError> {
        if !self.window_state.enabled() {
            return Err(ShellError::Unsupported);
        }
        self.window_state
            .save_now(&self.window)
            .map(|()| ShellValue::Done)
            .map_err(|error| ShellError::Failed(error.to_string()))
    }

    pub(super) fn restore_state_request(
        &mut self,
        events: &ActiveEventLoop,
        mask: crate::window_state::RestoreMask,
    ) -> Result<ShellValue, ShellError> {
        self.window_state
            .restore(&self.window, events, mask)
            .map(|()| ShellValue::Done)
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::Unsupported {
                    ShellError::Unsupported
                } else {
                    ShellError::Failed(error.to_string())
                }
            })
    }

    pub(super) fn retire(&mut self) {
        self.detach_window_services();
        self.window.set_visible(false);
        self.threads.begin_stop();
    }

    fn native_input(&mut self, event: &WindowEvent) {
        let threads = &self.threads;
        let snapshot = threads
            .hits
            .latest()
            .filter(|hit| Some(hit.viewport) == self.viewport.active);
        if self.shown
            && let Some(mut task) = self.input.event(
                event,
                Instant::now(),
                self.viewport.active,
                snapshot.as_deref(),
            )
        {
            if let Input::Key { composing, .. } = &mut task.input {
                *composing = self.ime.composing();
            }
            let decision = self.key_decision(&task);
            let _ = threads.commands.send(Command::Input {
                task,
                mouse: self.input.mouse_position(),
                snapshot: snapshot.clone(),
                reply: None,
                decision,
            });
        }
        if matches!(
            event,
            WindowEvent::CursorMoved { .. } | WindowEvent::CursorLeft { .. }
        ) {
            self.input
                .refresh_cursor(&self.window, self.viewport.active, snapshot.as_deref());
        }
    }

    fn ime_area(&mut self, area: Option<CursorArea>) {
        let control_pending = self.control_ime_pending;
        let was_allowed = self.ime.area.is_some();
        if let Some(edit) = self.ime.set_area(area, Instant::now()) {
            self.send_ime(edit);
        }
        if control_pending {
            self.control_ime_pending = self.ime.pending_empty();
        }
        if was_allowed != area.is_some() {
            self.window.set_ime_allowed(area.is_some());
        }
        if let Some(area) = area {
            area.apply(&self.window);
        }
    }

    fn native_ime(&mut self, ime: Ime) {
        self.control_ime_pending = false;
        if matches!(ime, Ime::Enabled)
            && let Some(area) = self.ime.area
        {
            // A fresh text-input binding must receive the area even when it
            // did not change while the window was unfocused.
            area.apply(&self.window);
        }
        for edit in self.ime.event(ime, Instant::now()).into_iter().flatten() {
            self.send_ime(edit);
        }
    }

    fn flush_ime(&mut self) {
        self.control_ime_pending = false;
        if let Some(edit) = self.ime.flush() {
            self.send_ime(edit);
        }
    }

    fn send_ime(&mut self, edit: Edit) {
        let _ = self.queue_ime(edit);
    }

    fn queue_ime(&mut self, edit: Edit) -> Result<(), HostError> {
        let task = self.input.ime(edit);
        self.threads
            .commands
            .send(Command::Input {
                task,
                mouse: None,
                snapshot: None,
                reply: None,
                decision: None,
            })
            .map_err(|_| failure("ThreadError", "render thread closed"))
    }

    fn control_ime(&mut self, input: control::ImeInput) -> Result<serde_json::Value, HostError> {
        let edits = self.ime.control_event(input.into_event(), Instant::now());
        for edit in edits.into_iter().flatten() {
            self.queue_ime(edit)?;
        }
        self.control_ime_pending = self.ime.pending_empty();
        Ok(json!({ "ok": true }))
    }

    pub(super) fn control(
        &mut self,
        Call {
            request,
            reply,
            received_at,
            ..
        }: Call,
    ) {
        if !matches!(&request, Request::Ime(_)) {
            self.flush_ime();
        }
        let tasks = &self.threads.tasks;
        match request {
            Request::Fullscreen {} => {
                control::send(reply, Ok(control::fullscreen(&self.stores.fullscreen)));
            }
            Request::LeaveFullscreen {} => {
                let result = control::leave_fullscreen(&self.stores.fullscreen, tasks);
                control::send(reply, result);
            }
            Request::Resize { width, height } => {
                let scale = self.window.scale_factor();
                let result = control::resize_viewport(width, height, scale).map(|view| {
                    if let Some(actual) = self
                        .window
                        .request_inner_size(PhysicalSize::<u32>::from(view.device))
                    {
                        self.resize(actual, scale);
                    }
                    json!({"ok":true})
                });
                control::send(reply, result);
            }
            Request::SetMinimized { minimized } => {
                self.set_minimized(minimized);
                control::send(reply, Ok(json!({ "ok": true })));
            }
            Request::MenuGet { presentation } => {
                control::send(reply, Ok(control::menu_view(&self.menu, presentation)));
            }
            Request::MenuSelect { path, generation } => {
                let result = control::menu_selection(&self.menu, &path, generation.as_deref())
                    .ok_or_else(|| failure("ControlError", "no enabled menu item at that path"))
                    .map(|item| {
                        self.select_menu_item(item);
                        json!({"ok":true})
                    });
                control::send(reply, result);
            }
            Request::MenuActivate { id } => match self.menu.command(&id) {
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
            },
            Request::Ime(input) => {
                control::send(reply, self.control_ime(input));
            }
            Request::Drop(args) => {
                let Some(viewport) = self.viewport.active else {
                    control::send(
                        reply,
                        Err(failure("ViewportError", "window has no active viewport")),
                    );
                    return;
                };
                match crate::drop::control_drop_input(&args) {
                    Ok(drop) => {
                        let snapshot = self
                            .threads
                            .hits
                            .latest()
                            .filter(|hit| hit.viewport == viewport);
                        let task = self.input.drop_task(
                            drop,
                            Instant::now(),
                            viewport,
                            snapshot.as_deref(),
                        );
                        self.send(Command::Input {
                            task,
                            mouse: self.input.mouse_position(),
                            snapshot,
                            reply: Some(reply),
                            decision: None,
                        });
                    }
                    Err(error) => control::send(reply, Err(error)),
                }
            }
            Request::ClipboardRead {}
            | Request::ClipboardWrite { .. }
            | Request::FileDialogQueue { .. }
            | Request::WindowList {}
            | Request::Quit {}
            | Request::OpenWindow { .. }
            | Request::CloseWindow {} => {
                unreachable!("handled by the app")
            }
            Request::AccessibilityDump(_) => {
                self.title.sync(tasks);
                control::dom_task(request, tasks, reply);
            }
            Request::Eval { .. } | Request::QueryRect { .. } => {
                control::dom_task(request, tasks, reply);
            }
            Request::CrashSignal {} => control::send(reply, crate::crash_monitor::forced_fault()),
            Request::CrashPanic {
                thread: crate::crash::Thread::Render,
            } => self.send(Command::CrashForTest),
            Request::CrashPanic { thread } => {
                control::send(reply, crate::crash::inject(thread, tasks))
            }
            Request::MemorySample {} => self.send(Command::MemorySample(reply)),
            Request::Overlays { names } => {
                control::send(
                    reply,
                    control::overlays(&self.threads.overlays, names.as_deref()),
                );
            }
            Request::WaitIdle { frames } => self.send(Command::WaitIdle { frames, reply }),
            Request::NextPresented(_) => self.send(Command::NextPresented(PresentationProbe {
                after: received_at,
                reply,
            })),
            Request::Screenshot { path } => self.send(Command::Screenshot(Capture {
                path,
                reply,
                deadline: received_at + self.stores.budget.request(),
            })),
            Request::Pointer(_) | Request::Wheel(_) | Request::Key(_) => {
                let Some(viewport) = self.viewport.active else {
                    control::send(
                        reply,
                        Err(failure("ViewportError", "window has no active viewport")),
                    );
                    return;
                };
                let snapshot = self
                    .threads
                    .hits
                    .latest()
                    .filter(|hit| hit.viewport == viewport);
                let task =
                    self.input
                        .synthetic(request, Instant::now(), viewport, snapshot.as_deref());
                let decision = self.key_decision(&task);
                self.send(Command::Input {
                    task,
                    mouse: self.input.mouse_position(),
                    snapshot,
                    reply: Some(reply),
                    decision,
                });
                self.refresh_cursor();
            }
        }
    }

    fn refresh_cursor(&mut self) {
        let snapshot = self.threads.hits.latest();
        self.input
            .refresh_cursor(&self.window, self.viewport.active, snapshot.as_deref());
    }

    fn send(&self, command: Command) {
        let _ = self.threads.commands.send(command);
    }

    /// Handles the developer overlay chord: flips the overlay, says so on
    /// stderr, and keeps the key from the page. Returns whether the key was
    /// the chord's, press or release.
    fn overlay_chord(&mut self, event: &WindowEvent) -> bool {
        use crate::overlay_control::Chord;
        let overlays = &self.threads.overlays;
        let WindowEvent::KeyboardInput { event: key, .. } = event else {
            return false;
        };
        if !overlays.chord_enabled() {
            return false;
        }
        match key.state {
            ElementState::Pressed => {
                let Some(chord) =
                    self.chord_keys
                        .press(self.modifiers, key.physical_key, self.ime.composing())
                else {
                    return false;
                };
                if !key.repeat {
                    let mask = match chord {
                        Chord::Toggle(overlay) => overlays.toggle(overlay),
                        Chord::Clear => overlays.set(oxreact_types::render::DebugOverlays::NONE),
                    };
                    eprintln!("oxreact: overlays: {mask}");
                }
                true
            }
            ElementState::Released => self.chord_keys.release(key.physical_key),
        }
    }

    pub(super) fn window_event(&mut self, event: WindowEvent) {
        if let Some(accessibility) = &mut self.accessibility {
            accessibility.process_event(&self.window, &event);
        }
        if let WindowEvent::Ime(ime) = event {
            self.native_ime(ime);
            return;
        }
        if let WindowEvent::ModifiersChanged(modifiers) = &event {
            self.modifiers = modifiers.state();
        }
        if self.overlay_chord(&event) {
            return;
        }
        if !self.control_ime_pending {
            self.flush_ime();
        }
        let window = &self.window;
        match event {
            WindowEvent::CloseRequested => self.request_close(),
            WindowEvent::Resized(size) => {
                self.resize(size, window.scale_factor());
                // Some platforms report minimize or restore through a resize.
                self.report_window_state();
            }
            WindowEvent::Moved(_) => self.window_state.observe(window, Instant::now(), true),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.resize(window.inner_size(), scale_factor)
            }
            WindowEvent::ThemeChanged(theme) => {
                crate::scrollbars::refresh(
                    &mut self.threads.media,
                    desktop_media(Some(theme)),
                    &self.threads.tasks,
                );
            }
            WindowEvent::RedrawRequested if !self.occluded => self.send(Command::Redraw {
                at: Instant::now(),
                refresh: refresh_interval(window),
            }),
            WindowEvent::Occluded(occluded) if self.shown => {
                self.occluded = occluded;
                if occluded {
                    self.redraw_at = None;
                    self.send(Command::Occluded);
                } else {
                    window.request_redraw();
                }
                self.report_window_state();
            }
            WindowEvent::Focused(false) => {
                if let Some(edit) = self.ime.disable(Instant::now()) {
                    self.send_ime(edit);
                }
                self.focused = false;
                self.report_window_state();
                self.native_input(&event);
            }
            WindowEvent::Focused(true) => {
                self.visibility.minimize_requested = false;
                self.focused = true;
                self.report_window_state();
                self.native_input(&event);
            }
            WindowEvent::HoveredFile(path) => self.drop.hovered_file(path),
            WindowEvent::HoveredFileCancelled => self.drop.hovered_file_cancelled(),
            WindowEvent::DroppedFile(path) => self.drop.dropped_file(path),
            event => self.native_input(&event),
        }
    }

    pub(super) fn show(&mut self) {
        self.shown = true;
        self.redraw_at = None;
        self.window.set_visible(true);
        self.report_window_state();
        self.refresh_cursor();
        eprintln!("oxreact-runtime presented its first frame");
    }

    pub(super) fn accessibility_output(&mut self, output: super::accessibility::DocumentOutput) {
        if let (Some(adapter), Some(lease)) = (&mut self.accessibility, &self.lease) {
            adapter.document_output(&self.window, output, &lease.handle);
        }
    }

    pub(super) fn update(&mut self, events: &ActiveEventLoop, update: WindowUpdate) {
        match update {
            WindowUpdate::Accessibility(request) => {
                if let Some(adapter) = &mut self.accessibility {
                    if matches!(request, oxreact_types::a11y::A11yRequest::Activate { .. }) {
                        self.title.sync(&self.threads.tasks);
                    }
                    adapter.receive(&self.window, request);
                }
            }
            WindowUpdate::RequestRedraw(at) if !self.occluded => {
                self.redraw_at = Some(self.redraw_at.map_or(at, |pending| at.min(pending)));
            }
            #[cfg(windows)]
            WindowUpdate::WakeRenderAt(at) => self.commit_deadline = Some(at),
            WindowUpdate::Presented => self.refresh_cursor(),
            WindowUpdate::ImeArea(area) => self.ime_area(area),
            WindowUpdate::Fullscreen { id, enter } => self.set_fullscreen(id, enter),
            WindowUpdate::WindowOp(op) => self.window_op(events, op),
            #[cfg(target_os = "linux")]
            WindowUpdate::DrawnMenuSelection(generation, path) => {
                if let Some(selection) = self.menu.presented_item(&generation, &path) {
                    self.select_menu_item(selection);
                }
            }
            WindowUpdate::Shortcut(action) => match action {
                WindowAction::Menu(selection) => self.select_menu_item(selection),
                #[cfg(target_os = "macos")]
                WindowAction::Quit => self.activate(Activation::Quit),
                #[cfg(target_os = "macos")]
                WindowAction::New => {
                    let _ = self.proxy.events.send_event(Event::NewWindow);
                }
                #[cfg(target_os = "macos")]
                WindowAction::HideOthers => {
                    use winit::platform::macos::ActiveEventLoopExtMacOS;
                    events.hide_other_applications();
                }
                #[cfg(target_os = "macos")]
                WindowAction::Hide => {
                    use winit::platform::macos::ActiveEventLoopExtMacOS;
                    events.hide_application();
                }
                #[cfg(target_os = "macos")]
                WindowAction::Minimize => {
                    self.set_minimized(true);
                }
            },
            WindowUpdate::RequestRedraw(_) => {}
        }
    }

    fn dispatch_drop(&mut self, drop: DropInput) {
        let Some(viewport) = self.viewport.active else {
            return;
        };
        if !self.shown {
            return;
        }
        let snapshot = self
            .threads
            .hits
            .latest()
            .filter(|hit| hit.viewport == viewport);
        let task = self
            .input
            .drop_task(drop, Instant::now(), viewport, snapshot.as_deref());
        self.send(Command::Input {
            task,
            mouse: self.input.mouse_position(),
            snapshot,
            reply: None,
            decision: None,
        });
    }

    #[cfg(target_os = "linux")]
    fn logical_to_css(&self, logical: Point) -> Point {
        Point {
            x: (f64::from(logical.x) / self.zoom) as f32,
            y: (f64::from(logical.y) / self.zoom) as f32,
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn wayland_drop_hover(&mut self, logical: Point) {
        let css = self.logical_to_css(logical);
        self.dispatch_drop(DropInput::Hover {
            css,
            mimes: Box::new([]),
        });
    }

    #[cfg(target_os = "linux")]
    pub(super) fn wayland_drop_leave(&mut self) {
        self.dispatch_drop(DropInput::Leave {
            css: Point { x: 0.0, y: 0.0 },
        });
    }

    #[cfg(target_os = "linux")]
    pub(super) fn wayland_drop_complete(
        &mut self,
        logical: Point,
        files: Vec<oxreact_types::host::FileHandle>,
    ) {
        let css = self.logical_to_css(logical);
        if files.is_empty() {
            self.dispatch_drop(DropInput::Leave { css });
            return;
        }
        let mimes: Box<[String]> = files.iter().map(|f| f.mime.clone()).collect();
        self.dispatch_drop(DropInput::Hover { css, mimes });
        self.dispatch_drop(DropInput::Drop {
            css,
            files: files.into_boxed_slice(),
        });
    }

    pub(super) fn before_wait(&mut self, now: Instant) -> Option<Instant> {
        if self.drop.has_pending()
            && let Some(viewport) = self.viewport.active
        {
            let css = crate::drop_cursor::window_cursor_css(&self.window, viewport).or_else(|| {
                self.input.mouse_position().map(|pos| Point {
                    x: (pos.x / viewport.scale) as f32,
                    y: (pos.y / viewport.scale) as f32,
                })
            });
            for drop in self.drop.flush(css) {
                self.dispatch_drop(drop);
            }
        } else if self.drop.is_active()
            && let Some(viewport) = self.viewport.active
        {
            let css = crate::drop_cursor::window_cursor_css(&self.window, viewport);
            if let Some(drop) = self.drop.poll(css, viewport.css.width, viewport.css.height) {
                self.dispatch_drop(drop);
            }
        }
        // AppKit wakes its run loop when the effective scroller preference changes.
        #[cfg(target_os = "macos")]
        {
            // AppKit may hide the entire application while a window is already occluded.
            self.report_visibility(self.window.is_minimized());
            let media = oxreact_types::engine::MediaState {
                scrollbars: crate::scrollbars::profile(),
                ..self.threads.media
            };
            crate::scrollbars::refresh(&mut self.threads.media, media, &self.threads.tasks);
        }
        if !self.control_ime_pending {
            self.flush_ime();
        }
        #[cfg(windows)]
        if self.commit_deadline.is_some_and(|at| at <= now) {
            self.commit_deadline = None;
            self.send(Command::WakeRender);
        }
        if self.redraw_at.is_some_and(|at| at <= now) {
            self.redraw_at = None;
            self.window.request_redraw();
        }
        // The tracker reports the first storage error without blocking the
        // window.
        let _ = self.window_state.flush_due(&self.window, now);
        let next = self.redraw_at;
        #[cfg(windows)]
        let next = next.into_iter().chain(self.commit_deadline).min();
        // Poll the cursor while OS files hover the window; see `crate::drop`.
        let poll = self.drop.is_active().then(|| now + DROP_POLL);
        next.into_iter()
            .chain(poll)
            .chain(self.window_state.deadline())
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_title_is_sent_on_demand_and_tracks_active_renames() {
        let (tasks, doc) = mpsc::channel();
        let mut title = WindowTitle::new("Initial".into());
        for rename in ["Before first request", "Current"] {
            title.set(rename.into(), false, &tasks);
        }
        assert!(doc.try_recv().is_err());
        let expect_title = |value| {
            assert!(matches!(doc.try_recv(), Ok(DocumentTask::WindowTitle(t)) if t == value));
        };

        title.sync(&tasks); // A one-shot dump does not subscribe the document.
        expect_title("Current");
        title.set("Before activation".into(), false, &tasks);
        assert!(doc.try_recv().is_err());
        title.sync(&tasks); // The full native tree starts with the latest title.
        expect_title("Before activation");
        title.set("Native rename".into(), true, &tasks);
        expect_title("Native rename");
        title.sync(&tasks);
        assert!(doc.try_recv().is_err());
        title.set("After deactivation".into(), false, &tasks);
        assert!(doc.try_recv().is_err());
        title.sync(&tasks);
        expect_title("After deactivation");
    }

    #[test]
    fn visibility_reaches_both_workers_after_first_present_and_only_on_changes() {
        let (tasks, doc) = mpsc::channel();
        let (commands, render) = mpsc::channel();
        let mut reporter = VisibilityReporter::default();
        let mut second = VisibilityReporter::default();
        let receive = |visibility, revision| {
            let expected = WindowVisibilityUpdate {
                visibility,
                revision,
            };
            assert!(
                matches!(doc.try_recv(), Ok(DocumentTask::WindowVisibility(u)) if u == expected)
            );
            assert!(matches!(render.try_recv(), Ok(Command::WindowVisibility(u)) if u == expected));
        };
        let quiet = || {
            assert!(doc.try_recv().is_err());
            assert!(render.try_recv().is_err());
        };
        reporter.report(false, Some(true), true, &tasks, &commands);
        quiet();
        reporter.report(true, Some(false), false, &tasks, &commands);
        receive(WindowVisibility::Visible, 1);
        reporter.report(true, Some(false), true, &tasks, &commands);
        receive(WindowVisibility::Occluded, 2);
        reporter.report(true, Some(true), true, &tasks, &commands);
        receive(WindowVisibility::Hidden, 3);
        reporter.report(true, Some(true), false, &tasks, &commands);
        quiet();
        reporter.report(true, Some(false), false, &tasks, &commands);
        receive(WindowVisibility::Visible, 4);
        // Wayland supplies no OS state. Neither focus loss nor a request to
        // unminimize is evidence of a restore; focus gain clears the request.
        second.report(true, None, false, &tasks, &commands);
        receive(WindowVisibility::Visible, 1);
        second.minimize_requested = true;
        second.report(true, None, false, &tasks, &commands);
        receive(WindowVisibility::Hidden, 2);
        second.report(true, None, false, &tasks, &commands);
        quiet();
        second.minimize_requested = false;
        second.report(true, None, false, &tasks, &commands);
        receive(WindowVisibility::Visible, 3);
    }
}
