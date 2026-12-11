// SPDX-License-Identifier: MIT

use std::{
    cell::{Cell, RefCell},
    fmt,
    rc::{Rc, Weak},
    sync::{Arc, atomic::Ordering},
};

use v8::{
    Context, Isolate, Local, OwnedIsolate, PinScope,
    inspector::{
        Channel, ChannelImpl, StringBuffer, StringView, V8Inspector, V8InspectorClient,
        V8InspectorClientImpl, V8InspectorClientTrustLevel, V8InspectorSession,
    },
};

use super::{InspectorTarget, Link, MAX_MESSAGE};

const GROUP: i32 = 1;

#[cfg(test)]
thread_local! {
    static INSTALLED: Cell<usize> = const { Cell::new(0) };
}

/// Keeps the session, channel and client on the isolate thread and disposes
/// all of them before disposing their isolate.
pub struct InspectedIsolate {
    session: Rc<InspectorSession>,
    isolate: OwnedIsolate,
}

impl fmt::Debug for InspectedIsolate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InspectedIsolate")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl InspectedIsolate {
    pub fn new(mut isolate: OwnedIsolate, target: InspectorTarget) -> Self {
        let session = InspectorSession::install(&mut isolate, target);
        Self { session, isolate }
    }

    pub fn parts(&mut self) -> (&mut Isolate, &InspectorSession) {
        (&mut self.isolate, &self.session)
    }
}

/// The V8 side of one discoverable target. The registration is retired and
/// the session is disconnected before its inspector is destroyed.
pub struct InspectorSession {
    target: InspectorTarget,
    pub(super) protocol: Rc<Protocol>,
    pub(super) attached: RefCell<Option<Attachment>>,
    root: RefCell<Option<v8::Global<Context>>>,
    pub(super) inspector: V8Inspector,
    default_context: DefaultContext,
    dev_origin: RefCell<Option<url::Url>>,
    paused: Cell<bool>,
    waiting: Cell<bool>,
    break_next: Cell<bool>,
}

pub(super) struct Attachment {
    pub(super) link: Arc<Link>,
    session: Rc<V8InspectorSession>,
    resources: Option<super::resources::Resources>,
}

impl fmt::Debug for InspectorSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InspectorSession")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

impl InspectorSession {
    #[cfg(test)]
    pub(crate) fn installation_count() -> usize {
        INSTALLED.get()
    }

    pub(crate) fn install(isolate: &mut Isolate, target: InspectorTarget) -> Rc<Self> {
        // SAFETY: The client lives inside this isolate's inspector, which its
        // owner drops before disposing the isolate. Only its pause callback uses the pointer.
        let raw = unsafe { isolate.as_raw_isolate_ptr() };
        #[cfg(test)]
        INSTALLED.set(INSTALLED.get() + 1);
        let session = Rc::new_cyclic(|owner| {
            let client = V8InspectorClient::new(Box::new(Client {
                owner: owner.clone(),
                raw,
            }));
            let worker_origin = match target.target.kind {
                super::TargetKind::Window => None,
                super::TargetKind::Worker => url::Url::parse(&target.target.url)
                    .ok()
                    .map(|url| url.origin().ascii_serialization()),
            };
            Self {
                target,
                protocol: Rc::new(Protocol {
                    worker_origin,
                    ..Default::default()
                }),
                attached: RefCell::default(),
                root: RefCell::default(),
                inspector: V8Inspector::create(isolate, client),
                default_context: DefaultContext(Cell::new(None)),
                dev_origin: RefCell::default(),
                paused: Cell::new(false),
                waiting: Cell::new(false),
                break_next: Cell::new(false),
            }
        });
        isolate.set_slot(Rc::downgrade(&session));
        session
    }

    pub(crate) fn current(scope: &PinScope) -> Option<Rc<Self>> {
        scope.get_slot::<Weak<Self>>()?.upgrade()
    }

    pub(crate) fn set_sources(&self, sources: &crate::ScriptSources, url: &url::Url) {
        let maps = sources.inspector_maps(url);
        if maps.is_none() {
            self.dev_origin
                .replace(url::Url::parse(&url.origin().ascii_serialization()).ok());
        }
        self.protocol.maps.replace(maps);
    }

    fn paused_changed(&self, paused: bool) {
        if let Some(notify) = &self.target.pause_changed {
            notify(paused);
        }
    }

    pub(crate) fn wait_for_start(&self, scope: &PinScope) {
        self.waiting.set(true);
        self.paused_changed(true);
        let signal = self.target.signal();
        while let Some(generation) = signal.generation() {
            self.pump(scope);
            if !self.waiting.get() {
                self.break_next.set(true);
                break;
            }
            signal.wait(generation);
        }
        self.waiting.set(false);
        self.paused_changed(false);
    }

    pub(crate) fn before_script(scope: &PinScope) {
        if let Some(owner) = Self::current(scope)
            && owner.break_next.replace(false)
            && let Some(active) = owner.attached.borrow().as_ref()
        {
            active
                .session
                .schedule_pause_on_next_statement(b"Break on start"[..].into(), b"{}"[..].into());
        }
    }

    pub fn context_created(
        &self,
        scope: &PinScope,
        context: Local<Context>,
        name: &str,
        auxiliary: &serde_json::Value,
        root: bool,
    ) {
        let name: Vec<_> = name.encode_utf16().collect();
        let aux: Vec<_> = auxiliary.to_string().encode_utf16().collect();
        self.inspector.context_created(
            context,
            GROUP,
            name.as_slice().into(),
            aux.as_slice().into(),
        );
        if root {
            self.root.replace(Some(v8::Global::new(scope, context)));
        }
    }

    pub fn context_destroyed(&self, scope: &PinScope, context: Local<Context>) {
        if self
            .root
            .borrow()
            .as_ref()
            .is_some_and(|root| Local::new(scope, root) == context)
        {
            self.root.take();
        }
        self.inspector.context_destroyed(context);
    }

    fn dispatch(&self, session: &V8InspectorSession, link: &Arc<Link>, command: &str) {
        if let Ok(request) = serde_json::from_str::<serde_json::Value>(command) {
            if let Some(active) = self.attached.borrow().as_ref()
                && let Some(resources) = &active.resources
                && resources.dispatch(&request, link)
            {
                return;
            }
            match request["method"].as_str() {
                Some("Runtime.enable") => self.protocol.exceptions.enabled.set(true),
                Some("Runtime.disable") => self.protocol.exceptions.enabled.set(false),
                _ if matches!(self.target.target.kind, super::TargetKind::Window)
                    && self.protocol.page.dispatch(&request, link) =>
                {
                    return;
                }
                _ => {}
            }
        }
        session.dispatch_protocol_message(command.as_bytes().into());
    }

    /// Run on a wake from the transport. A finite batch yields to other
    /// document work even if a client continuously submits commands.
    pub fn pump(&self, scope: &PinScope) {
        let target = &self.target.target;
        target.wake_pending.store(false, Ordering::Release);
        let current = target.connection.lock().unwrap().clone();
        let Some(link) = current else {
            self.attached.take();
            return;
        };
        let active = self
            .attached
            .borrow()
            .as_ref()
            .filter(|active| Arc::ptr_eq(&active.link, &link))
            .map(|active| active.session.clone());
        let session = active.unwrap_or_else(|| {
            self.attached.take();
            self.protocol.page.enabled.set(false);
            self.protocol.exceptions.enabled.set(false);
            let session = Rc::new(self.inspector.connect(
                GROUP,
                Channel::new(Box::new(Output(link.clone(), self.protocol.clone()))),
                StringView::empty(),
                V8InspectorClientTrustLevel::FullyTrusted,
            ));
            self.attached.replace(Some(Attachment {
                link: link.clone(),
                session: session.clone(),
                resources: self
                    .dev_origin
                    .borrow()
                    .clone()
                    .map(super::resources::Resources::new),
            }));
            session
        });
        let root = self
            .root
            .borrow()
            .as_ref()
            .map(|root| Local::new(scope, root));
        self.default_context.during(root, || {
            for _ in 0..32 {
                let Ok(command) = link.commands.lock().unwrap().try_recv() else {
                    return;
                };
                if *link.cancel.borrow() {
                    return;
                }
                self.dispatch(&session, &link, &command.text);
            }
            target.notify();
        });
    }
}

// rusty_v8 gives ensure_default_context_in_group no HandleScope. Supply a
// local from the scope enclosing synchronous dispatch, including on reentry.
struct DefaultContext(Cell<Option<Local<'static, Context>>>);

impl DefaultContext {
    fn during(&self, context: Option<Local<Context>>, run: impl FnOnce()) {
        struct Restore<'a>(&'a DefaultContext, Option<Local<'static, Context>>);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.0.set(self.1);
            }
        }
        // SAFETY: Only the private V8 client below reads the erased handle.
        // V8 consumes it synchronously on this thread. Restore removes it on
        // return or unwind, before the handle scope supplying context can end.
        let context = context.map(|local| unsafe { local.extend_lifetime_unchecked() });
        let _restore = Restore(self, self.0.replace(context));
        run();
    }
}

struct Client {
    owner: Weak<InspectorSession>,
    raw: v8::UnsafeRawIsolatePtr,
}

impl V8InspectorClientImpl for Client {
    fn ensure_default_context_in_group(&self, group: i32) -> Option<Local<'_, Context>> {
        if group != GROUP {
            return None;
        }
        self.owner.upgrade()?.default_context.0.get()
    }

    fn run_if_waiting_for_debugger(&self, _: i32) {
        if let Some(owner) = self.owner.upgrade() {
            owner.waiting.set(false);
        }
    }

    fn quit_message_loop_on_pause(&self) {
        if let Some(owner) = self.owner.upgrade() {
            owner.paused.set(false);
        }
    }

    fn run_message_loop_on_pause(&self, _: i32) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let Some((link, session)) = owner
            .attached
            .borrow()
            .as_ref()
            .map(|active| (active.link.clone(), active.session.clone()))
        else {
            return;
        };
        // SAFETY: V8 enters this callback on the owner thread with the paused
        // isolate current. The scope and local handles end before the callback returns.
        let mut isolate = unsafe { Isolate::from_raw_isolate_ptr(self.raw) };
        // SAFETY: This is V8's synchronous inspector callback for this isolate.
        v8::callback_scope!(unsafe scope, &mut isolate);
        let root = owner
            .root
            .borrow()
            .as_ref()
            .map(|root| Local::new(scope, root));
        owner.paused.set(true);
        owner.paused_changed(true);
        owner.default_context.during(root, || {
            let signal = owner.target.signal();
            while let Some(generation) = signal.generation() {
                if !owner.paused.get() || *link.cancel.borrow() {
                    break;
                }
                let command = link.commands.lock().unwrap().try_recv();
                if let Ok(command) = command {
                    owner.dispatch(&session, &link, &command.text);
                } else {
                    signal.wait(generation);
                }
            }
        });
        owner.paused.set(false);
        owner.paused_changed(false);
    }
}

#[derive(Default)]
pub(super) struct Protocol {
    worker_origin: Option<String>,
    pub(super) page: super::page::Page,
    pub(super) exceptions: super::exceptions::Exceptions,
    maps: RefCell<Option<super::maps::PackedMaps>>,
}

impl Protocol {
    fn notification(&self, message: &str) -> Option<String> {
        let mut event: serde_json::Value = serde_json::from_str(message).ok()?;
        match event["method"].as_str()? {
            "Runtime.executionContextCreated" => {
                let context = &mut event["params"]["context"];
                let origin = match &self.worker_origin {
                    Some(origin) => origin.clone(),
                    None => self.page.origin(context["auxData"]["frameId"].as_str()?)?,
                };
                context["origin"] = origin.into();
            }
            "Debugger.scriptParsed" => {
                let params = &mut event["params"];
                let reference = params["sourceMapURL"].as_str()?;
                if reference.is_empty() {
                    return None;
                }
                let maps = self.maps.borrow();
                let maps = maps.as_ref()?;
                let script = params["url"].as_str()?;
                match maps.inline(script, reference) {
                    Ok(Some(map)) => params["sourceMapURL"] = map.into(),
                    Ok(None) => return None,
                    Err(error) => {
                        eprintln!("oxreact inspector: source map for {script}: {error}");
                        return None;
                    }
                }
            }
            "Runtime.consoleAPICalled" => {
                let warning = event["params"]["type"] == "warning";
                let frames = event["params"]["stackTrace"]["callFrames"].as_array_mut()?;
                let mut wrappers = frames
                    .iter()
                    .take_while(|f| f["url"] == "oxreact-runtime:///console.js")
                    .count();
                // The layout detector warns synchronously from the journal.
                // DevTools should link to the read that forced the layout.
                if warning
                    && frames
                        .get(wrappers)
                        .is_some_and(|f| f["url"] == "oxreact-runtime:///journal.js")
                    && let Some(app) = frames.iter().position(|f| {
                        f["url"]
                            .as_str()
                            .is_some_and(|url| !url.starts_with("oxreact-runtime:"))
                    })
                {
                    wrappers = app;
                }
                if wrappers == 0 {
                    return None;
                }
                frames.drain(..wrappers);
            }
            _ => return None,
        }
        Some(event.to_string())
    }
}

struct Output(Arc<Link>, Rc<Protocol>);

impl Output {
    fn send(&self, message: v8::UniquePtr<StringBuffer>, notification: bool) {
        let buffer = message.unwrap();
        let view = buffer.string();
        if view.len() > MAX_MESSAGE {
            self.0.cancel.send_replace(true);
            return;
        }
        // V8's JSON protocol encoder writes UTF-8 bytes. StringView's Display
        // treats the 8-bit form as Latin-1, which would corrupt these frames.
        let message = match view.characters8() {
            Some(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            None => view.to_string(),
        };
        let message = if notification
            && (message.starts_with(r#"{"method":"Runtime.executionContextCreated""#)
                || message.starts_with(r#"{"method":"Runtime.consoleAPICalled""#)
                || message.starts_with(r#"{"method":"Debugger.scriptParsed""#))
        {
            self.1.notification(&message).unwrap_or(message)
        } else {
            message
        };
        let revoked =
            if notification && message.starts_with(r#"{"method":"Runtime.exceptionThrown""#) {
                self.1.exceptions.replay_revocation(&message)
            } else {
                None
            };
        self.0.reply(message);
        if let Some(id) = revoked {
            super::exceptions::revoke(&self.0, id);
        }
    }
}

impl ChannelImpl for Output {
    fn send_response(&self, _: i32, message: v8::UniquePtr<StringBuffer>) {
        self.send(message, false);
    }
    fn send_notification(&self, message: v8::UniquePtr<StringBuffer>) {
        self.send(message, true);
    }
    fn flush_protocol_notifications(&self) {}
}
