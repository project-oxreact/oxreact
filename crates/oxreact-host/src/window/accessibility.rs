// SPDX-License-Identifier: MIT
//! AccessKit may call the three handlers on different threads. Capture the
//! window address in the dispatch closure and deliver every request to winit.
use std::sync::{Arc, Mutex};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, TreeUpdate};
use accesskit_winit::{Adapter, WindowEvent};
use winit::{event_loop::ActiveEventLoop, window::Window};

pub(super) struct WindowAdapter {
    pub(super) adapter: Adapter,
    handlers: Handlers,
    // An initial request may arrive before the document has its first viewport.
    pending_initial: Option<u64>,
}

impl WindowAdapter {
    pub(super) fn new(
        events: &ActiveEventLoop,
        window: &Window,
        dispatch: impl Fn(u64, WindowEvent) + Send + Sync + 'static,
    ) -> Self {
        let _registration = oxreact_gpu::StartupSpan::new("accessibility-adapter");
        let handlers = Handlers::new(dispatch);
        Self {
            adapter: handlers.attach(events, window),
            handlers,
            pending_initial: None,
        }
    }

    pub(super) fn receive(&mut self, epoch: u64, event: WindowEvent) {
        match event {
            WindowEvent::InitialTreeRequested if self.handlers.active_epoch() == Some(epoch) => {
                self.pending_initial = Some(epoch);
            }
            WindowEvent::AccessibilityDeactivated if self.pending_initial == Some(epoch) => {
                self.pending_initial = None;
            }
            _ => (),
        }
    }
}

#[derive(Default)]
struct Lifetime {
    epoch: u64,
    active: bool,
}

struct Shared {
    lifetime: Mutex<Lifetime>,
    // The Unix adapter calls deactivate *after* releasing its internal lock,
    // on the same bus thread that will next activate it. Finish any old
    // publication before letting that thread initialize another native tree.
    publication: Mutex<()>,
    dispatch: Box<dyn Fn(u64, WindowEvent) + Send + Sync>,
}

#[derive(Clone)]
pub(super) struct Handlers(Arc<Shared>);

impl Handlers {
    pub(super) fn new(dispatch: impl Fn(u64, WindowEvent) + Send + Sync + 'static) -> Self {
        Self(Arc::new(Shared {
            lifetime: Mutex::default(),
            publication: Mutex::default(),
            dispatch: Box::new(dispatch),
        }))
    }

    pub(super) fn attach(&self, events: &ActiveEventLoop, window: &Window) -> Adapter {
        Adapter::with_direct_handlers(events, window, self.clone(), self.clone(), self.clone())
    }

    fn activate(&self, lifetime: &mut Lifetime) {
        lifetime.epoch = lifetime
            .epoch
            .checked_add(1)
            .expect("accessibility epochs exhausted");
        lifetime.active = true;
        (self.0.dispatch)(lifetime.epoch, WindowEvent::InitialTreeRequested);
    }

    pub(super) fn active_epoch(&self) -> Option<u64> {
        let lifetime = self.0.lifetime.lock().unwrap();
        lifetime.active.then_some(lifetime.epoch)
    }

    pub(super) fn request_full(&self, epoch: u64) {
        let mut lifetime = self.0.lifetime.lock().unwrap();
        if lifetime.active && lifetime.epoch == epoch {
            self.activate(&mut lifetime);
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
        self.activate(&mut self.0.lifetime.lock().unwrap());
        None
    }
}

impl ActionHandler for Handlers {
    fn do_action(&mut self, request: ActionRequest) {
        let lifetime = self.0.lifetime.lock().unwrap();
        if lifetime.active {
            (self.0.dispatch)(lifetime.epoch, WindowEvent::ActionRequested(request));
        }
    }
}

impl DeactivationHandler for Handlers {
    fn deactivate_accessibility(&mut self) {
        let _publication = self.0.publication.lock().unwrap();
        let mut lifetime = self.0.lifetime.lock().unwrap();
        if lifetime.active {
            lifetime.active = false;
            (self.0.dispatch)(lifetime.epoch, WindowEvent::AccessibilityDeactivated);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use accesskit::{Action, NodeId, TreeId};
    use std::{cell::Cell, sync::mpsc};

    #[test]
    fn registration_is_lazy_and_reconnect_rejects_old_publications_and_actions() {
        let (sender, receiver) = mpsc::channel();
        let mut handlers = Handlers::new(move |epoch, event| sender.send((epoch, event)).unwrap());
        let builds = Cell::new(0);
        let build = || builds.set(builds.get() + 1);
        let action = ActionRequest {
            target_tree: TreeId::ROOT,
            target_node: NodeId(11),
            action: Action::Click,
            data: None,
        };
        handlers.publish(0, build);
        handlers.do_action(action.clone());
        assert_eq!(builds.get(), 0);
        assert!(receiver.try_recv().is_err());
        assert!(handlers.request_initial_tree().is_none());
        let (first, event) = receiver.try_recv().unwrap();
        assert_eq!(event, WindowEvent::InitialTreeRequested);
        handlers.publish(first, build);
        handlers.do_action(action.clone());
        assert_eq!(
            receiver.try_recv().unwrap(),
            (first, WindowEvent::ActionRequested(action.clone()))
        );
        handlers.deactivate_accessibility();
        handlers.do_action(action);
        assert_eq!(
            receiver.try_recv().unwrap(),
            (first, WindowEvent::AccessibilityDeactivated)
        );
        assert!(receiver.try_recv().is_err());
        handlers.publish(first, build);
        handlers.request_initial_tree();
        let (second, _) = receiver.try_recv().unwrap();
        handlers.request_full(first);
        assert!(receiver.try_recv().is_err());
        handlers.publish(first, build);
        handlers.publish(second, build);
        assert_eq!(builds.get(), 2);
        handlers.request_full(second);
        assert_eq!(
            receiver.try_recv().unwrap(),
            (second + 1, WindowEvent::InitialTreeRequested)
        );
    }

    #[test]
    fn publication_can_receive_a_reentrant_action_and_reactivation_outlives_it() {
        use std::sync::mpsc::channel;
        use std::time::Duration;

        let (events, received) = channel();
        let mut handlers = Handlers::new(move |epoch, event| events.send((epoch, event)).unwrap());
        handlers.request_initial_tree();
        let (epoch, _) = received.try_recv().unwrap();
        let mut platform = handlers.clone();
        let mut reentrant = handlers.clone();
        let (publishing, enter) = channel();
        let (started, retiring) = channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                enter.recv_timeout(Duration::from_secs(2)).unwrap();
                started.send(()).unwrap();
                platform.deactivate_accessibility();
                platform.request_initial_tree();
            });
            handlers.publish(epoch, || {
                publishing.send(()).unwrap();
                retiring.recv_timeout(Duration::from_secs(2)).unwrap();
                reentrant.do_action(ActionRequest {
                    target_tree: TreeId::ROOT, target_node: NodeId(11),
                    action: Action::Focus, data: None,
                });
                assert!(matches!(received.try_recv(), Ok((n, WindowEvent::ActionRequested(_))) if n == epoch));
            });
        });
        assert_eq!(
            received.try_recv().unwrap(),
            (epoch, WindowEvent::AccessibilityDeactivated)
        );
        assert_eq!(
            received.try_recv().unwrap(),
            (epoch + 1, WindowEvent::InitialTreeRequested)
        );
        handlers.publish(epoch, || panic!("stale delta reached the new native tree"));
    }
}
