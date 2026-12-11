// SPDX-License-Identifier: MIT

use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use oxreact_assets::Pack;
use oxreact_types::host::{
    AppWindowId, AuxiliaryWindow, HostError, WindowContext, WindowDelivery, WindowReceiver,
};
use url::Url;
type SendEvent = Arc<dyn Fn(Event) -> bool + Send + Sync>;

use super::{
    Event,
    accessibility::{DocumentOutput, PendingPublications},
    app_location,
};
use crate::failure;

#[derive(Clone, Default)]
pub(super) struct Ids(Arc<AtomicU64>);

impl Ids {
    pub(super) fn reserve(&self) -> AppWindowId {
        let previous = self
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("window IDs exhausted");
        AppWindowId((previous + 1).try_into().unwrap())
    }

    pub(super) fn last(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

pub(super) struct Lease {
    pub(super) handle: Arc<Handle>,
    opener: Option<Arc<Handle>>,
}

impl Lease {
    pub(super) fn new(
        id: AppWindowId,
        events: SendEvent,
        opener: Option<Arc<Handle>>,
        script_opened: bool,
    ) -> Self {
        let session = opener
            .as_ref()
            .map(|w| w.session.lock().unwrap().clone())
            .unwrap_or_default();
        let group = opener.as_ref().map(|w| w.group.clone()).unwrap_or_default();
        Self {
            handle: Arc::new(Handle {
                group,
                session: Arc::new(Mutex::new(session)),
                name: Default::default(),
                inbox: Default::default(),
                publications: Default::default(),
                events_sink: Default::default(),
                id,
                events,
                closed: AtomicBool::new(false),
                script_opened,
            }),
            opener,
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.handle.closed.store(true, Ordering::Release);
        *self.handle.inbox.lock().unwrap() = Inbox::default();
        self.handle.take_publications();
    }
}

#[derive(Default)]
struct Inbox {
    pending: Vec<WindowDelivery>,
    receiver: Option<WindowReceiver>,
}

pub(super) struct Handle {
    session: Arc<oxreact_types::host::WindowSession>,
    group: Arc<Mutex<Vec<Weak<Handle>>>>,
    name: Mutex<String>,
    inbox: Mutex<Inbox>,
    publications: Mutex<PendingPublications>,
    events_sink: Mutex<Option<Weak<dyn oxreact_types::native::NativeEvents>>>,
    pub(super) id: AppWindowId,
    events: SendEvent,
    closed: AtomicBool,
    script_opened: bool,
}

impl Handle {
    pub(super) fn take_publications(&self) -> PendingPublications {
        std::mem::take(&mut *self.publications.lock().unwrap())
    }

    fn publish(&self, update: oxreact_types::a11y::A11yUpdate) {
        let wake = {
            let mut pending = self.publications.lock().unwrap();
            !self.closed() && pending.push(update)
        };
        if wake {
            (self.events)(Event::DocumentAccessibility(
                self.id,
                DocumentOutput::PublicationsReady,
            ));
        }
    }

    pub(super) fn emit(&self, event: &str, payload: &str) {
        let sink = self
            .events_sink
            .lock()
            .unwrap()
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(sink) = sink {
            sink.emit(event, payload.to_owned());
        }
    }
    fn deliver(&self, delivery: WindowDelivery) {
        let mut inbox = self.inbox.lock().unwrap();
        if self.closed() {
            return;
        }
        if let Some(receiver) = &inbox.receiver {
            receiver(delivery);
        } else if inbox.pending.len() < 256 {
            inbox.pending.push(delivery);
        }
    }
}

impl AuxiliaryWindow for Handle {
    fn post(&self, message: oxreact_types::host::PostedMessage) {
        self.deliver(WindowDelivery::Message(message));
    }
    fn id(&self) -> AppWindowId {
        self.id
    }
    fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    fn focus(&self) {
        if !self.closed() {
            let _ = (self.events)(Event::FocusWindow(self.id));
        }
    }
    fn request_close(&self) {
        if self.script_opened && !self.closed() {
            let _ = (self.events)(Event::CloseAuxiliary(self.id));
        }
    }
}

pub(super) struct Context {
    pub(super) shortcuts: Option<std::sync::Weak<crate::shell::shortcuts::Service>>,
    pub(super) tray: Option<std::sync::Weak<crate::shell::tray::Service>>,
    pub(super) notifications: Option<Arc<dyn oxreact_types::host::DesktopNotifications>>,
    pub(super) window_state: bool,
    pub(super) initial_activation: Option<Arc<oxreact_types::native::Activation>>,
    label: String,
    ids: Ids,
    current: Arc<Handle>,
    opener: Option<Arc<Handle>>,
    entry: Url,
    pack: Arc<Pack>,
}

impl Context {
    pub(super) fn new(ids: Ids, lease: &Lease, entry: Url, pack: Arc<Pack>, label: String) -> Self {
        Self {
            ids,
            label,
            initial_activation: None,
            notifications: None,
            window_state: false,
            shortcuts: None,
            tray: None,
            current: lease.handle.clone(),
            opener: lease.opener.clone(),
            entry,
            pack,
        }
    }
}

impl WindowContext for Context {
    fn connect_accessibility(
        &self,
        receive: oxreact_types::host::AccessibilityReceiver,
    ) -> Option<oxreact_types::host::AccessibilityPublisher> {
        let window = &self.current;
        if window.closed()
            || !(window.events)(Event::DocumentAccessibility(
                window.id,
                DocumentOutput::Ready(receive),
            ))
        {
            return None;
        }
        let window = Arc::downgrade(window);
        Some(Box::new(move |update| {
            if let Some(window) = window.upgrade() {
                window.publish(update);
            }
        }))
    }

    fn shortcut_client(&self) -> Option<Arc<dyn oxreact_types::native::ShortcutClient>> {
        let handle = Arc::downgrade(&self.current);
        Some(
            self.shortcuts
                .as_ref()?
                .upgrade()?
                .client(self.current.id, move || {
                    handle.upgrade().is_some_and(|w| !w.closed())
                }),
        )
    }
    fn tray_client(&self) -> Option<Arc<dyn oxreact_types::native::TrayClient>> {
        let handle = Arc::downgrade(&self.current);
        Some(
            self.tray
                .as_ref()?
                .upgrade()?
                .client(self.current.id, move || {
                    handle.upgrade().is_some_and(|w| !w.closed())
                }),
        )
    }
    fn notifications(&self) -> Option<Arc<dyn oxreact_types::host::DesktopNotifications>> {
        self.notifications.clone()
    }
    fn window_state_enabled(&self) -> bool {
        self.window_state
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn initial_activation(&self) -> Option<Arc<oxreact_types::native::Activation>> {
        self.initial_activation.clone()
    }
    fn watch_activations(&self, receiver: Weak<oxreact_types::host::ActivationReceiver>) {
        (self.current.events)(Event::WatchActivations(self.current.id, receiver));
    }
    fn attach_events(&self, sink: Arc<dyn oxreact_types::native::NativeEvents>) {
        *self.current.events_sink.lock().unwrap() = Some(Arc::downgrade(&sink));
    }
    fn window_command(&self, json: &str, reply: oxreact_types::native::NativeReply) {
        match serde_json::from_str(json) {
            Ok(command) if !self.current.closed() => {
                (self.current.events)(Event::LabeledWindow(self.current.id, command, reply));
            }
            Ok(_) => reply(Err(serde_json::json!("window closed").to_string())),
            Err(error) => reply(Err(serde_json::json!(error.to_string()).to_string())),
        }
    }
    fn session(&self) -> Arc<oxreact_types::host::WindowSession> {
        self.current.session.clone()
    }
    fn current(&self) -> Arc<dyn AuxiliaryWindow> {
        self.current.clone()
    }
    fn opener(&self) -> Option<Arc<dyn AuxiliaryWindow>> {
        self.opener
            .clone()
            .map(|handle| handle as Arc<dyn AuxiliaryWindow>)
    }
    fn receive(&self, receiver: WindowReceiver) {
        let mut inbox = self.current.inbox.lock().unwrap();
        for delivery in inbox.pending.drain(..) {
            receiver(delivery);
        }
        inbox.receiver = Some(receiver);
    }
    fn name(&self) -> String {
        self.current.name.lock().unwrap().clone()
    }
    fn set_name(&self, name: String) {
        let mut group = self.current.group.lock().unwrap();
        group.retain(|w| {
            w.upgrade()
                .is_some_and(|w| !w.closed() && w.id != self.current.id)
        });
        *self.current.name.lock().unwrap() = name;
        group.push(Arc::downgrade(&self.current));
    }
    fn open(
        &self,
        absolute_url: &str,
        target: &str,
        noopener: bool,
    ) -> Result<Arc<dyn AuxiliaryWindow>, HostError> {
        if self.current.closed() {
            return Err(failure("WindowError", "the source window has closed"));
        }
        let location = if absolute_url.is_empty() {
            None
        } else {
            let requested =
                Url::parse(absolute_url).map_err(|error| failure("WindowError", error))?;
            Some(app_location(
                &self.entry,
                Some(requested.as_str()),
                &self.pack,
            )?)
        };
        let mut group = self.current.group.lock().unwrap();
        group.retain(|w| w.upgrade().is_some_and(|w| !w.closed()));
        let named = !target.is_empty() && !target.eq_ignore_ascii_case("_blank");
        if named
            && !noopener
            && let Some(existing) = group
                .iter()
                .filter_map(Weak::upgrade)
                .find(|w| *w.name.lock().unwrap() == target)
        {
            if let Some(location) = location {
                existing.deliver(WindowDelivery::Navigate(location.into()));
            }
            existing.focus();
            return Ok(existing);
        }
        let location =
            location.ok_or_else(|| failure("WindowError", "a new window requires an app URL"))?;
        let lease = Lease::new(
            self.ids.reserve(),
            self.current.events.clone(),
            (!noopener).then(|| self.current.clone()),
            true,
        );
        let handle = lease.handle.clone();
        if named && !noopener {
            *handle.name.lock().unwrap() = target.to_owned();
            group.push(Arc::downgrade(&handle));
        }
        if !(self.current.events)(Event::OpenAuxiliary(lease, location)) {
            return Err(failure("WindowError", "the app has closed"));
        }
        Ok(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, sync::mpsc};

    use crate::document::{DocumentChannels, DocumentControl, WindowDocument};
    use oxreact_compositor::{FrameMailbox, Painter};
    use oxreact_types::{
        Size,
        render::{FrameTick, ResourceMessage, Viewport, resource_channel},
    };

    fn fixture_pack() -> Arc<Pack> {
        crate::document::initialize_v8();
        Arc::new(
            crate::document::open_pack(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime.oxpak"),
            )
            .unwrap(),
        )
    }

    fn tick() -> FrameTick {
        crate::static_tick(Viewport {
            css: Size {
                width: 320.,
                height: 240.,
            },
            device: [320, 240],
            scale: 1.,
            epoch: 1,
        })
    }

    fn start_document<'pack>(
        pack: &'pack Arc<Pack>,
        origins: &oxreact_js::AppOrigins,
        context: Context,
    ) -> (
        oxreact_js::document::DocumentRunner<'pack>,
        Arc<FrameMailbox>,
        mpsc::Receiver<ResourceMessage>,
    ) {
        let mailbox = Arc::<FrameMailbox>::default();
        let (resources, updates) = resource_channel();
        let runner = crate::document::runner(
            pack,
            Painter::new(mailbox.clone(), resources.clone()),
            DocumentChannels {
                document: Some(WindowDocument {
                    origins: origins.clone(),
                    location: context.entry.clone(),
                    context: Arc::new(context),
                }),
                resources,
                host_requests: mpsc::channel().0,
                canvas: None,
                native: None,
                updater: false,
                tap: None,
                inspector: None,
                forced_layout: false,
            },
            tick(),
            true,
            DocumentControl {
                shutdown: Default::default(),
                frame_demand: Default::default(),
            },
            std::time::Instant::now,
        )
        .unwrap();
        (runner, mailbox, updates)
    }

    #[test]
    fn closing_the_window_disconnects_its_accessibility_publisher() {
        use super::super::accessibility::DocumentOutput;
        use accesskit::{NodeId, TreeId, TreeUpdate};
        use oxreact_types::a11y::{A11yUpdate, FullOrDelta};

        let ids = Ids::default();
        let (send, events) = mpsc::channel();
        let lease = Lease::new(
            ids.reserve(),
            Arc::new(move |e| send.send(e).is_ok()),
            None,
            false,
        );
        let id = lease.handle.id;
        let pack = fixture_pack();
        let url = crate::document::document_location(&pack).unwrap().0;
        let context = Context::new(ids, &lease, url, pack, "main".into());
        let publish = context.connect_accessibility(Box::new(|_| {})).unwrap();
        assert!(
            matches!(events.try_recv(), Ok(Event::DocumentAccessibility(owner, DocumentOutput::Ready(_))) if owner == id)
        );
        let focus = A11yUpdate {
            epoch: 1,
            sequence: 1,
            kind: FullOrDelta::Delta,
            update: TreeUpdate {
                tree_id: TreeId::ROOT,
                tree: None,
                nodes: Vec::new(),
                focus: NodeId(1),
            },
        };
        for _ in 0..1_000 {
            publish(focus.clone());
        }
        assert!(
            matches!(events.try_recv(), Ok(Event::DocumentAccessibility(owner, DocumentOutput::PublicationsReady)) if owner == id)
        );
        drop(lease);
        publish(focus);
        assert!(context.connect_accessibility(Box::new(|_| {})).is_none());
        assert!(matches!(events.try_recv(), Err(mpsc::TryRecvError::Empty)));
    }

    #[test]
    fn packed_window_runner_shares_storage_with_its_frames_only() {
        let pack = fixture_pack();
        let url = crate::document::document_location(&pack).unwrap().0;
        let ids = Ids::default();
        let primary = Lease::new(ids.reserve(), Arc::new(|_| true), None, false);
        let origins = oxreact_js::AppOrigins::default();
        let start = |lease: &Lease| {
            start_document(
                &pack,
                &origins,
                Context::new(ids.clone(), lease, url.clone(), pack.clone(), "main".into()),
            )
        };
        let (mut first, mailbox, _updates) = start(&primary);
        assert_eq!(first.eval(r#"
            const frame = document.body.appendChild(document.createElement('iframe'));
            frame.contentWindow.sessionStorage.setItem('preview', 'first');
            [sessionStorage.preview, frame.contentDocument.URL, frame.contentDocument.body.childElementCount]
        "#).unwrap(), r#"["first","about:blank",0]"#);
        first.frame(tick()).unwrap();
        assert_eq!(mailbox.take_latest().unwrap().id.0, 1);
        // An opened window starts with a copy of its opener's session.
        let secondary = Lease::new(
            ids.reserve(),
            Arc::new(|_| true),
            Some(primary.handle.clone()),
            true,
        );
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let (mut other, _, _updates) = start(&secondary);
                assert_eq!(other.eval(r#"
                    const w = document.body.appendChild(document.createElement('iframe')).contentWindow;
                    const inherited = w.sessionStorage.preview;
                    w.sessionStorage.preview = 'second';
                    [inherited,sessionStorage.preview]
                "#).unwrap(), r#"["first","second"]"#);
            }).join().unwrap();
        });
        assert_eq!(
            first
                .eval("frame.contentWindow.sessionStorage.preview")
                .unwrap(),
            r#""first""#
        );
    }

    #[test]
    fn a_stock_document_receives_pending_launches_on_subscription() {
        use crate::shell::{activation::Launch, launches::Launches};
        let pack = fixture_pack();
        let url = crate::document::document_location(&pack).unwrap().0;
        let ids = Ids::default();
        let (send, events) = mpsc::channel();
        let lease = Lease::new(
            ids.reserve(),
            Arc::new(move |event| send.send(event).is_ok()),
            None,
            false,
        );
        let mut context = Context::new(ids, &lease, url, pack.clone(), "main".into());
        let launch = Launch {
            argv: vec!["notes://open".into()],
            cwd: std::env::temp_dir(),
        };
        let associations =
            serde_json::from_value(serde_json::json!({"urlSchemes":["notes"]})).unwrap();
        let queue = Launches::new(associations, launch.clone(), false);
        context.initial_activation = Some(queue.initial());
        assert!(queue.submit(launch, || true));
        let (mut runner, _, _updates) = start_document(&pack, &Default::default(), context);
        runner
            .eval(
                r#"
            const api = globalThis[Symbol.for("oxreact.native")];
            const received = [];
            api.activation.getInitial().then(a => received.push(["initial", a.id]));
            const off = api.activation.onOpen(a => received.push([a.id, a.targets[0].url]));
        "#,
            )
            .unwrap();
        let Event::WatchActivations(id, observer) = events.try_recv().unwrap() else {
            panic!("page did not register for desktop launches");
        };
        assert_eq!(id, AppWindowId::PRIMARY);
        let launches = queue.take_page();
        for a in &launches {
            observer.upgrade().unwrap()(a.clone());
        }
        // A busy document can exhaust its per-turn time budget after one task.
        for _ in launches {
            runner.run_ready().unwrap();
        }
        assert_eq!(
            runner.eval("received").unwrap(),
            r#"[["initial","1"],["1","notes://open"],["2","notes://open"]]"#
        );
        runner.eval("off()").unwrap();
        assert!(observer.upgrade().is_none());
    }

    #[test]
    fn a_stock_document_owns_only_its_notifications_and_releases_them_on_exit() {
        use oxreact_types::{
            host::{DesktopNotificationReceiver, DesktopNotificationUpdate, DesktopNotifications},
            native::{
                NotificationEvent, NotificationEventKind, NotificationPermission,
                NotificationRequest, ShellReply, ShellValue,
            },
        };
        struct Desktop {
            calls: mpsc::Sender<(NotificationRequest, ShellReply)>,
            watcher: Mutex<Option<Weak<DesktopNotificationReceiver>>>,
            available: AtomicBool,
        }
        impl DesktopNotifications for Desktop {
            fn permission(&self) -> Option<NotificationPermission> {
                self.available
                    .load(Ordering::Relaxed)
                    .then_some(NotificationPermission::Granted)
            }
            fn watch(&self, receiver: Weak<DesktopNotificationReceiver>) {
                *self.watcher.lock().unwrap() = Some(receiver);
            }
            fn request(&self, req: NotificationRequest, reply: ShellReply) {
                self.calls.send((req, reply)).unwrap();
            }
        }
        let pack = fixture_pack();
        let url = crate::document::document_location(&pack).unwrap().0;
        let ids = Ids::default();
        let lease = Lease::new(ids.reserve(), Arc::new(|_| true), None, false);
        let (calls, requests) = mpsc::channel();
        let desktop = Arc::new(Desktop {
            calls,
            watcher: Mutex::default(),
            available: false.into(),
        });
        let mut context = Context::new(ids, &lease, url, pack.clone(), "main".into());
        context.notifications = Some(desktop.clone());
        let (mut runner, _, _updates) = start_document(&pack, &Default::default(), context);
        assert_eq!(runner.eval("'Notification' in window").unwrap(), "false");
        let watcher = desktop.watcher.lock().unwrap().clone().unwrap();
        desktop.available.store(true, Ordering::Relaxed);
        watcher.upgrade().unwrap()(DesktopNotificationUpdate::PermissionChanged);
        runner.run_ready().unwrap();
        runner
            .eval(
                r#"
            const observed = [Notification.permission];
            const n = new Notification("Done", { body: "saved", silent: true });
            n.onshow = n.onclick = n.onclose = e => { observed.push(e.type); e.preventDefault(); };
        "#,
            )
            .unwrap();
        let (NotificationRequest::Show(options), reply) = requests.try_recv().unwrap() else {
            panic!("expected show")
        };
        assert!(options.silent);
        assert_eq!(options.body, "saved");
        reply(Ok(ShellValue::NotificationId(55)));
        for id in [77, 55] {
            watcher.upgrade().unwrap()(DesktopNotificationUpdate::Event(NotificationEvent {
                id,
                kind: NotificationEventKind::Click,
            }));
            runner.run_ready().unwrap();
        }
        assert_eq!(
            runner.eval("observed").unwrap(),
            r#"["granted","show","click"]"#
        );
        drop(runner);
        let (request, _) = requests.try_recv().unwrap();
        assert_eq!(request, NotificationRequest::Close(55));
        assert!(watcher.upgrade().is_none());
    }

    #[test]
    fn reserve_before_creation_and_invalidate_all_handles_on_close_or_failure() {
        let (send, receive) = mpsc::channel();
        let ids = Ids::default();
        let primary = Lease::new(
            ids.reserve(),
            Arc::new(move |event| send.send(event).is_ok()),
            None,
            false,
        );
        let pack = Arc::new(
            crate::document::open_pack(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime.oxpak"),
            )
            .unwrap(),
        );
        let entry = crate::document::document_location(&pack).unwrap().0;
        let context = Context::new(
            ids.clone(),
            &primary,
            entry.clone(),
            pack.clone(),
            "main".into(),
        );
        context.current().request_close();
        assert!(receive.try_recv().is_err());
        assert!(
            context
                .open("https://example.org/", "_blank", false)
                .is_err()
        );
        let url = entry.join("/draw").unwrap();
        for noopener in [false, true] {
            let child = context.open(url.as_str(), "_blank", noopener).unwrap();
            assert!(!child.closed());
            child.focus();
            child.request_close();
            let Event::OpenAuxiliary(lease, location) = receive.try_recv().unwrap() else {
                panic!("expected open")
            };
            assert_eq!(location, url);
            let other = Context::new(
                ids.clone(),
                &lease,
                entry.clone(),
                pack.clone(),
                "other".into(),
            );
            assert_eq!(other.current().id(), child.id());
            assert_eq!(
                other.opener().map(|w| w.id()),
                (!noopener).then_some(AppWindowId::PRIMARY)
            );
            assert!(matches!(receive.try_recv(), Ok(Event::FocusWindow(id)) if id == child.id()));
            assert!(
                matches!(receive.try_recv(), Ok(Event::CloseAuxiliary(id)) if id == child.id())
            );
            drop(lease);
            assert!(child.closed());
            assert!(other.open(url.as_str(), "_blank", false).is_err());
            child.focus();
            assert!(receive.try_recv().is_err());
        }
    }
}
