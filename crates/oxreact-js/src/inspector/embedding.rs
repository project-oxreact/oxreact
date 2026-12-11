// SPDX-License-Identifier: MIT

use std::{
    cell::{Cell, RefCell},
    fmt,
    rc::Rc,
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

/// Keeps the session, channel and client on the isolate thread and disposes
/// all of them before disposing their isolate.
pub struct InspectedIsolate {
    session: InspectorSession,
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
        let default_context = Rc::new(DefaultContext(Cell::new(None)));
        let client = V8InspectorClient::new(Box::new(Client(default_context.clone())));
        let inspector = V8Inspector::create(&mut isolate, client);
        Self {
            session: InspectorSession {
                target,
                attached: RefCell::default(),
                root: RefCell::default(),
                inspector,
                default_context,
            },
            isolate,
        }
    }

    pub fn parts(&mut self) -> (&mut Isolate, &InspectorSession) {
        (&mut self.isolate, &self.session)
    }
}

/// The V8 side of one discoverable target. The registration is retired and
/// the session is disconnected before its inspector is destroyed.
pub struct InspectorSession {
    target: InspectorTarget,
    attached: RefCell<Option<Attachment>>,
    root: RefCell<Option<v8::Global<Context>>>,
    inspector: V8Inspector,
    default_context: Rc<DefaultContext>,
}

struct Attachment {
    link: Arc<Link>,
    session: Rc<V8InspectorSession>,
}

impl fmt::Debug for InspectorSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InspectorSession")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

impl InspectorSession {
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
            let session = Rc::new(self.inspector.connect(
                GROUP,
                Channel::new(Box::new(Output(link.clone()))),
                StringView::empty(),
                V8InspectorClientTrustLevel::FullyTrusted,
            ));
            self.attached.replace(Some(Attachment {
                link: link.clone(),
                session: session.clone(),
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
                session.dispatch_protocol_message(command.text.as_bytes().into());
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

struct Client(Rc<DefaultContext>);

impl V8InspectorClientImpl for Client {
    fn ensure_default_context_in_group(&self, group: i32) -> Option<Local<'_, Context>> {
        if group == GROUP { self.0.0.get() } else { None }
    }
}

struct Output(Arc<Link>);

impl Output {
    fn send(&self, message: v8::UniquePtr<StringBuffer>) {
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
        self.0.reply(message);
    }
}

impl ChannelImpl for Output {
    fn send_response(&self, _: i32, message: v8::UniquePtr<StringBuffer>) {
        self.send(message);
    }
    fn send_notification(&self, message: v8::UniquePtr<StringBuffer>) {
        self.send(message);
    }
    fn flush_protocol_notifications(&self) {}
}
