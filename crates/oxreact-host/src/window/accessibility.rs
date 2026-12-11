// SPDX-License-Identifier: MIT
//! AccessKit may call the three handlers on different threads. Capture the
//! window address in the dispatch closure and deliver every request to winit.
use std::sync::{Arc, Mutex};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, TreeUpdate};
use accesskit_winit::Adapter;
use oxreact_types::a11y::{A11yRequest, A11yUpdate};
use winit::{event_loop::ActiveEventLoop, window::Window};

pub(super) enum DocumentOutput {
    Ready(oxreact_types::host::AccessibilityReceiver),
    Tree(Box<A11yUpdate>),
}

pub(super) struct WindowAdapter {
    pub(super) adapter: Adapter,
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
            handlers,
            document: Default::default(),
        }
    }

    pub(super) fn receive(&mut self, request: A11yRequest) {
        self.document.forward(self.handlers.active_epoch(), request);
    }

    pub(super) fn document_output(&mut self, output: DocumentOutput) {
        match output {
            DocumentOutput::Ready(receive) => {
                self.document.connect(self.handlers.active_epoch(), receive)
            }
            DocumentOutput::Tree(update) => {
                self.document.apply(&self.handlers, *update, |tree| {
                    self.adapter.update_if_active(|| tree)
                });
            }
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
    active: bool,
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
                active: false,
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
        lifetime.active = true;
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
            .filter(|l| l.active)
            .map(|l| l.epoch)
    }

    pub(super) fn request_full(&self, epoch: u64) {
        if let Some(lifetime) = self.0.lifetime.lock().unwrap().as_mut()
            && lifetime.active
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
            && lifetime.active
        {
            (lifetime.dispatch)(A11yRequest::Action {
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
            && lifetime.active
        {
            lifetime.active = false;
            (lifetime.dispatch)(A11yRequest::Deactivate {
                epoch: lifetime.epoch,
            });
        }
    }
}

#[cfg(test)]
mod tests;
