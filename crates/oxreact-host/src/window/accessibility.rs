// SPDX-License-Identifier: MIT
//! AccessKit may call the three handlers on different threads. Capture the
//! window address in the dispatch closure and deliver every request to winit.
use std::sync::{Arc, Mutex};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, TreeUpdate};
use accesskit_winit::Adapter;
use oxreact_types::a11y::{A11yActionToken, A11yRequest, A11yUpdate};
use winit::{event::WindowEvent, event_loop::ActiveEventLoop, window::Window};

pub(super) enum DocumentOutput {
    Ready(oxreact_types::host::AccessibilityReceiver),
    PublicationsReady,
}

/// Keep short bursts of focus and live-region transitions in order. If the
/// event loop falls further behind, the document must start a new baseline.
const MAX_PENDING: usize = 8;

#[derive(Default)]
pub(super) struct PendingPublications {
    updates: Vec<A11yUpdate>,
    overflowed: bool,
}

impl PendingPublications {
    /// Only the transition from empty needs to wake the window thread.
    pub(super) fn push(&mut self, update: A11yUpdate) -> bool {
        let wake = self.updates.is_empty();
        if let Some(first) = self.updates.first() {
            if update.epoch < first.epoch {
                return false;
            }
            if update.epoch > first.epoch {
                self.updates.clear();
                self.overflowed = false;
            }
        }
        if self.updates.len() == MAX_PENDING {
            self.overflowed = true;
        } else {
            self.updates.push(update);
        }
        wake
    }

    fn deliver(self, handlers: &Handlers, mut apply: impl FnMut(A11yUpdate)) {
        let resync = self
            .updates
            .first()
            .filter(|_| self.overflowed)
            .map(|u| u.epoch);
        for update in self.updates {
            apply(update);
        }
        if let Some(epoch) = resync {
            handlers.request_full(epoch);
        }
    }
}

pub(super) struct WindowAdapter {
    adapter: Adapter,
    trace: bool,
    handlers: Handlers,
    document: DocumentConnection,
}

#[derive(Default)]
struct DocumentConnection {
    receiver: Option<oxreact_types::host::AccessibilityReceiver>,
    pending_initial: Option<u64>,
    applied: Option<(u64, u64)>,
}

impl DocumentConnection {
    fn connect(
        &mut self,
        active: Option<u64>,
        receive: oxreact_types::host::AccessibilityReceiver,
    ) {
        if let Some(epoch) = self
            .pending_initial
            .take()
            .filter(|epoch| Some(*epoch) == active)
        {
            receive(A11yRequest::Activate { epoch });
        }
        self.receiver = Some(receive);
    }

    fn forward(&mut self, active: Option<u64>, request: A11yRequest) {
        match &request {
            A11yRequest::Activate { epoch } => {
                if Some(*epoch) != active {
                    return;
                }
                self.applied = None;
                if self.receiver.is_none() {
                    self.pending_initial = Some(*epoch);
                }
            }
            A11yRequest::Deactivate { epoch } => {
                if self.pending_initial == Some(*epoch) {
                    self.pending_initial = None;
                }
                if self.applied.is_some_and(|(e, _)| e == *epoch) {
                    self.applied = None;
                }
            }
            A11yRequest::Action { epoch, .. } => {
                if Some(*epoch) != active || !self.applied.is_some_and(|(e, _)| e == *epoch) {
                    return;
                }
            }
        }
        if let Some(receive) = &self.receiver {
            receive(request);
        }
    }

    fn apply(
        &mut self,
        handlers: &Handlers,
        publication: A11yUpdate,
        deliver: impl FnOnce(TreeUpdate),
    ) {
        let epoch = publication.epoch;
        handlers.publish(epoch, || {
            let last = self
                .applied
                .filter(|(e, _)| *e == epoch)
                .map(|(_, seq)| seq);
            if !publication.follows(epoch, last) {
                handlers.request_full(epoch);
                return;
            }
            self.applied = Some((epoch, publication.sequence));
            deliver(publication.update);
        });
    }
}

impl WindowAdapter {
    pub(super) fn new(
        events: &ActiveEventLoop,
        window: &Window,
        dispatch: impl Fn(A11yRequest) + Send + Sync + 'static,
    ) -> Self {
        let _registration = oxreact_gpu::StartupSpan::new("accessibility-adapter");
        let handlers = Handlers::new(dispatch);
        Self {
            adapter: handlers.attach(events, window),
            trace: std::env::var_os("OXREACT_ENGINE_TIMINGS").is_some_and(|v| v == "1"),
            handlers,
            document: Default::default(),
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.handlers.active_epoch().is_some()
    }

    pub(super) fn process_event(&mut self, window: &Window, event: &WindowEvent) {
        if self.trace
            && let WindowEvent::Focused(focused) = event
        {
            eprintln!(
                "oxreact-accessibility host window={:?} focus event={focused}",
                window.id()
            );
        }
        #[cfg(target_os = "macos")]
        if matches!(event, WindowEvent::Focused(_)) {
            self.sync_appkit_focus(window);
            return;
        }
        self.adapter.process_event(window, event);
    }

    #[cfg(target_os = "macos")]
    fn sync_appkit_focus(&mut self, window: &Window) {
        // winit queues an initial Focused(false). By delivery, our Metal
        // window may already be key. AppKit's isKeyWindow is authoritative.
        let focused = window.has_focus();
        if self.trace {
            eprintln!(
                "oxreact-accessibility host window={:?} AppKit key={focused}",
                window.id()
            );
        }
        self.adapter
            .process_event(window, &WindowEvent::Focused(focused));
    }

    pub(super) fn receive(&mut self, window: &Window, request: A11yRequest) {
        // Seed AccessKit's placeholder with the current window focus before
        // the document publishes its first tree, including for a late client.
        #[cfg(target_os = "macos")]
        if matches!(request, A11yRequest::Activate { .. }) {
            self.sync_appkit_focus(window);
        }
        if self.trace {
            let id = window.id();
            let focused = window.has_focus();
            match &request {
                A11yRequest::Activate { epoch } => {
                    eprintln!(
                        "oxreact-accessibility host window={id:?} activate epoch={epoch} focused={focused}"
                    );
                }
                A11yRequest::Action { epoch, request, .. } => {
                    // Avoid logging field values and other action payloads.
                    eprintln!(
                        "oxreact-accessibility host window={id:?} action={:?} target={:?} epoch={epoch} focused={focused}",
                        request.action, request.target_node
                    );
                }
                A11yRequest::Deactivate { .. } => {}
            }
        }
        self.document.forward(self.handlers.active_epoch(), request);
    }

    pub(super) fn document_output(
        &mut self,
        window: &Window,
        output: DocumentOutput,
        handle: &super::context::Handle,
    ) {
        match output {
            DocumentOutput::Ready(receive) => {
                if self.trace {
                    eprintln!(
                        "oxreact-accessibility host window={:?} document connected",
                        window.id()
                    );
                }
                self.document.connect(self.handlers.active_epoch(), receive)
            }
            DocumentOutput::PublicationsReady => handle.take_publications().deliver(&self.handlers, |update| {
                let epoch = update.epoch;
                let sequence = update.sequence;
                self.document.apply(&self.handlers, update, |tree| {
                    self.adapter.update_if_active(|| {
                        if self.trace {
                            eprintln!("oxreact-accessibility adapter window={:?} epoch={epoch} sequence={sequence} focus={:?} nodes={}",
                                window.id(), tree.focus, tree.nodes.len());
                        }
                        tree
                    })
                });
            }),
        }
    }
}

impl Drop for WindowAdapter {
    fn drop(&mut self) {
        // Unix unregisters asynchronously. Disable every callback clone before
        // dropping the platform adapter, including on failed window startup.
        self.handlers.retire();
    }
}

struct Lifetime {
    epoch: u64,
    session: Option<Arc<()>>,
    dispatch: Box<dyn Fn(A11yRequest) + Send + Sync>,
}

struct Shared {
    lifetime: Mutex<Option<Lifetime>>,
    // The Unix adapter calls deactivate *after* releasing its internal lock,
    // on the same bus thread that will next activate it. Finish any old
    // publication before letting that thread initialize another native tree.
    publication: Mutex<()>,
}

#[derive(Clone)]
pub(super) struct Handlers(Arc<Shared>);

impl Handlers {
    pub(super) fn new(dispatch: impl Fn(A11yRequest) + Send + Sync + 'static) -> Self {
        Self(Arc::new(Shared {
            lifetime: Mutex::new(Some(Lifetime {
                epoch: 0,
                session: None,
                dispatch: Box::new(dispatch),
            })),
            publication: Mutex::default(),
        }))
    }

    pub(super) fn attach(&self, events: &ActiveEventLoop, window: &Window) -> Adapter {
        Adapter::with_direct_handlers(events, window, self.clone(), self.clone(), self.clone())
    }

    fn retire(&self) {
        self.0.lifetime.lock().unwrap().take();
    }

    fn activate(lifetime: &mut Lifetime) {
        lifetime.epoch = lifetime
            .epoch
            .checked_add(1)
            .expect("accessibility epochs exhausted");
        lifetime.session = Some(Arc::new(()));
        (lifetime.dispatch)(A11yRequest::Activate {
            epoch: lifetime.epoch,
        });
    }

    pub(super) fn active_epoch(&self) -> Option<u64> {
        self.0
            .lifetime
            .lock()
            .unwrap()
            .as_ref()
            .filter(|l| l.session.is_some())
            .map(|l| l.epoch)
    }

    pub(super) fn request_full(&self, epoch: u64) {
        if let Some(lifetime) = self.0.lifetime.lock().unwrap().as_mut()
            && lifetime.session.is_some()
            && lifetime.epoch == epoch
        {
            Self::activate(lifetime);
        }
    }

    pub(super) fn publish(&self, epoch: u64, update: impl FnOnce()) {
        let _publication = self.0.publication.lock().unwrap();
        if self.active_epoch() == Some(epoch) {
            // Do not hold the lifetime lock while notifying platform clients:
            // an action callback may run inside this call.
            update();
        }
    }
}

impl ActivationHandler for Handlers {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        if let Some(lifetime) = self.0.lifetime.lock().unwrap().as_mut() {
            Self::activate(lifetime);
        }
        None
    }
}

impl ActionHandler for Handlers {
    fn do_action(&mut self, request: ActionRequest) {
        if let Some(lifetime) = self.0.lifetime.lock().unwrap().as_ref()
            && let Some(session) = &lifetime.session
        {
            (lifetime.dispatch)(A11yRequest::Action {
                session: A11yActionToken::new(session),
                epoch: lifetime.epoch,
                request,
            });
        }
    }
}

impl DeactivationHandler for Handlers {
    fn deactivate_accessibility(&mut self) {
        let _publication = self.0.publication.lock().unwrap();
        if let Some(lifetime) = self.0.lifetime.lock().unwrap().as_mut()
            && lifetime.session.take().is_some()
        {
            (lifetime.dispatch)(A11yRequest::Deactivate {
                epoch: lifetime.epoch,
            });
        }
    }
}

#[cfg(test)]
mod tests;
