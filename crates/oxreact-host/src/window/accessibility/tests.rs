// SPDX-License-Identifier: MIT
use super::*;
use accesskit::{Action, Node, NodeId, Role, TreeId, TreeInfo};
use oxreact_types::a11y::FullOrDelta;
use std::{cell::Cell, sync::mpsc, time::Duration};

fn publication(epoch: u64, seq: u64) -> A11yUpdate {
    let root = NodeId(1);
    A11yUpdate {
        epoch,
        sequence: seq,
        kind: if seq == 0 {
            FullOrDelta::Full
        } else {
            FullOrDelta::Delta
        },
        update: TreeUpdate {
            tree_id: TreeId::ROOT,
            focus: root,
            nodes: vec![(root, Node::new(Role::Window))],
            tree: (seq == 0).then(|| TreeInfo::new(root)),
        },
    }
}

fn focus_request() -> ActionRequest {
    ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: NodeId(1),
        data: None,
    }
}

fn assert_focus(action: A11yRequest, expected_epoch: u64) -> A11yActionToken {
    let A11yRequest::Action {
        epoch,
        session,
        request,
    } = action
    else {
        panic!("expected a native focus action");
    };
    assert_eq!(epoch, expected_epoch);
    assert_eq!(request, focus_request());
    assert!(session.is_current());
    session
}

fn connect(doc: &mut DocumentConnection, active: Option<u64>) -> mpsc::Receiver<A11yRequest> {
    let (sender, receiver) = mpsc::channel();
    doc.connect(
        active,
        Box::new(move |request| sender.send(request).unwrap()),
    );
    receiver
}

#[test]
fn an_early_initial_request_reaches_the_document_after_its_viewport() {
    let mut doc = DocumentConnection::default();
    let activate = A11yRequest::Activate { epoch: 1 };
    doc.forward(Some(1), activate.clone());
    let requests = connect(&mut doc, Some(1));
    assert_eq!(requests.try_recv(), Ok(activate));
    assert!(requests.try_recv().is_err());

    let mut doc = DocumentConnection::default();
    doc.forward(Some(1), A11yRequest::Activate { epoch: 1 });
    doc.forward(None, A11yRequest::Deactivate { epoch: 1 });
    assert!(connect(&mut doc, None).try_recv().is_err());
}

#[test]
fn adapter_requires_a_full_baseline_and_recovers_from_an_interrupted_sequence() {
    let (sender, recv) = mpsc::channel();
    let mut handlers = Handlers::new(move |event| sender.send(event).unwrap());
    let mut document = DocumentConnection::default();
    let requests = connect(&mut document, None);
    let publications = Cell::new(0);
    let apply = |_| publications.set(publications.get() + 1);
    handlers.do_action(focus_request());
    document.apply(&handlers, publication(1, 0), apply);
    assert_eq!(publications.get(), 0);
    assert!(recv.try_recv().is_err());
    handlers.request_initial_tree();
    let forward = |doc: &mut DocumentConnection, handlers: &Handlers| {
        doc.forward(handlers.active_epoch(), recv.try_recv().unwrap())
    };
    forward(&mut document, &handlers);
    assert_eq!(requests.try_recv(), Ok(A11yRequest::Activate { epoch: 1 }));
    handlers.do_action(focus_request());
    forward(&mut document, &handlers);
    assert!(requests.try_recv().is_err());
    document.apply(&handlers, publication(1, 0), apply);
    document.apply(&handlers, publication(1, 1), apply);
    handlers.do_action(focus_request());
    forward(&mut document, &handlers);
    let queued = assert_focus(requests.try_recv().unwrap(), 1);
    document.apply(&handlers, publication(1, 3), apply);
    assert!(!queued.is_current());
    assert_eq!(publications.get(), 2);
    forward(&mut document, &handlers);
    assert_eq!(requests.try_recv(), Ok(A11yRequest::Activate { epoch: 2 }));
    document.apply(&handlers, publication(1, 2), apply);
    document.apply(&handlers, publication(2, 0), apply);
    assert_eq!(publications.get(), 3);
    handlers.do_action(focus_request());
    forward(&mut document, &handlers);
    assert_focus(requests.try_recv().unwrap(), 2);
    handlers.deactivate_accessibility();
    document.apply(&handlers, publication(2, 1), apply);
    assert_eq!(publications.get(), 3);
}

#[test]
fn document_thread_publishes_full_then_delta_in_response_to_native_actions() {
    let mut document = DocumentConnection::default();
    let requests = connect(&mut document, None);
    let (send_update, updates) = mpsc::channel();
    let (send_request, callbacks) = mpsc::channel();
    let mut platform = Handlers::new(move |request| send_request.send(request).unwrap());
    let wait = Duration::from_secs(5);
    std::thread::scope(|threads| {
        threads.spawn(move || {
            assert_eq!(
                requests.recv_timeout(wait),
                Ok(A11yRequest::Activate { epoch: 1 })
            );
            send_update.send(publication(1, 0)).unwrap();
            assert_focus(requests.recv_timeout(wait).unwrap(), 1);
            send_update.send(publication(1, 1)).unwrap();
        });
        platform.request_initial_tree();
        document.forward(
            platform.active_epoch(),
            callbacks.recv_timeout(wait).unwrap(),
        );
        document.apply(&platform, updates.recv_timeout(wait).unwrap(), |tree| {
            assert!(tree.tree.is_some())
        });
        platform.do_action(focus_request());
        document.forward(
            platform.active_epoch(),
            callbacks.recv_timeout(wait).unwrap(),
        );
        document.apply(&platform, updates.recv_timeout(wait).unwrap(), |tree| {
            assert!(tree.tree.is_none())
        });
        assert_eq!(document.applied, Some((1, 1)));
    });
}

#[test]
fn publication_allows_reentrant_actions_and_fences_unix_reactivation() {
    let (sender, received) = mpsc::channel();
    let mut handlers = Handlers::new(move |req| sender.send(req).unwrap());
    handlers.request_initial_tree();
    assert_eq!(
        received.try_recv().unwrap(),
        A11yRequest::Activate { epoch: 1 }
    );
    let mut platform = handlers.clone();
    let mut reentrant = handlers.clone();
    let (publishing, enter) = mpsc::channel();
    let (started, retiring) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            enter.recv_timeout(Duration::from_secs(2)).unwrap();
            started.send(()).unwrap();
            platform.deactivate_accessibility();
            platform.request_initial_tree();
        });
        handlers.publish(1, || {
            publishing.send(()).unwrap();
            retiring.recv_timeout(Duration::from_secs(2)).unwrap();
            reentrant.do_action(focus_request());
            assert_focus(received.try_recv().unwrap(), 1);
        });
    });
    assert_eq!(
        received.try_recv().unwrap(),
        A11yRequest::Deactivate { epoch: 1 }
    );
    assert_eq!(
        received.try_recv().unwrap(),
        A11yRequest::Activate { epoch: 2 }
    );
    handlers.publish(1, || panic!("stale delta reached the new native tree"));
}

#[test]
fn retiring_one_window_disconnects_pending_and_late_native_callbacks() {
    let (send, requests) = mpsc::channel();
    let mut closing = Handlers::new(move |req| send.send(req).unwrap());
    let mut late = closing.clone();
    let (send, other_requests) = mpsc::channel();
    let mut other = Handlers::new(move |req| send.send(req).unwrap());

    closing.request_initial_tree();
    other.request_initial_tree();
    assert_eq!(requests.recv().unwrap(), A11yRequest::Activate { epoch: 1 });
    assert_eq!(
        other_requests.recv().unwrap(),
        A11yRequest::Activate { epoch: 1 }
    );
    closing.do_action(focus_request());
    let queued = assert_focus(requests.recv().unwrap(), 1);
    closing.retire();
    assert!(!queued.is_current());
    late.do_action(focus_request());
    late.deactivate_accessibility();
    late.request_initial_tree();
    late.request_full(1);
    late.publish(1, || panic!("late publication reached a closed window"));
    assert_eq!(late.active_epoch(), None);
    assert_eq!(requests.try_recv(), Err(mpsc::TryRecvError::Disconnected));

    other.do_action(focus_request());
    let queued = assert_focus(other_requests.recv().unwrap(), 1);
    other.deactivate_accessibility();
    assert!(!queued.is_current());
    assert_eq!(
        other_requests.recv().unwrap(),
        A11yRequest::Deactivate { epoch: 1 }
    );
    other.request_initial_tree();
    assert_eq!(
        other_requests.recv().unwrap(),
        A11yRequest::Activate { epoch: 2 }
    );
}

#[cfg(target_os = "linux")]
mod atspi {
    use super::*;
    use accesskit::Live;
    use accesskit_atspi_common::{
        Adapter as AtspiAdapter, AdapterCallback, AppContext, Event, FullNodeId, InterfaceSet,
        NodeIdOrRoot, ObjectEvent, State,
    };

    struct Listener(mpsc::Sender<Event>);

    impl AdapterCallback for Listener {
        fn register_interfaces(&self, _: &AtspiAdapter, _: FullNodeId, _: InterfaceSet) {}
        fn unregister_interfaces(&self, _: &AtspiAdapter, _: FullNodeId, _: InterfaceSet) {}
        fn emit_event(&self, _: &AtspiAdapter, event: Event) {
            self.0.send(event).unwrap();
        }
    }

    #[test]
    fn focus_only_and_live_deltas_reach_the_native_adapter_in_order() {
        let (send, events) = mpsc::channel();
        let mut handlers = Handlers::new(|_| {});
        handlers.request_initial_tree();
        let mut doc = DocumentConnection::default();

        let root_id = NodeId(1);
        let button_id = NodeId(2);
        let status_id = NodeId(3);
        let mut root = Node::new(Role::Window);
        root.set_children([button_id]);
        let mut button = Node::new(Role::Button);
        button.set_label("Continue");
        button.add_action(Action::Focus);
        let mut initial = publication(1, 0);
        initial.update.nodes = vec![(root_id, root.clone()), (button_id, button)];
        let mut native = None;
        doc.apply(&handlers, initial, |tree| {
            native = Some(AtspiAdapter::new(
                &AppContext::new(None),
                Listener(send),
                tree,
                true,
                Default::default(),
                handlers.clone(),
            ));
        });
        let mut native = native.unwrap();
        events.try_iter().for_each(drop);

        let mut delta = |seq, nodes| {
            let mut update = publication(1, seq);
            update.update.nodes = nodes;
            update.update.focus = button_id;
            doc.apply(&handlers, update, |tree| native.update(tree));
        };
        delta(1, vec![]);
        let mut status = Node::new(Role::Status);
        status.set_live(Live::Polite);
        status.set_label("Saving");
        root.set_children([button_id, status_id]);
        delta(
            2,
            vec![(root_id, root.clone()), (status_id, status.clone())],
        );
        status.set_label("Saved");
        delta(3, vec![(status_id, status.clone())]);
        delta(4, vec![(status_id, status)]);
        root.set_children([button_id]);
        delta(5, vec![(root_id, root)]);

        let mut focused = Vec::new();
        let mut announcements = Vec::new();
        for event in events.try_iter() {
            if let Event::Object {
                target: NodeIdOrRoot::Node(id),
                event,
            } = event
            {
                match event {
                    ObjectEvent::StateChanged(State::Focused, true) => focused.push(id),
                    ObjectEvent::Announcement(name, politeness) => {
                        announcements.push((name, politeness as i32))
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(focused.len(), 1);
        let accessible = native.platform_node(focused[0]);
        assert_eq!(accessible.name().unwrap(), "Continue");
        // AT-SPI uses 1 for polite. The unchanged update and removal stay silent.
        assert_eq!(announcements, [("Saving".into(), 1), ("Saved".into(), 1)]);

        drop(native);
        assert!(events.try_iter().any(|e| matches!(
            e,
            Event::Object {
                target: NodeIdOrRoot::Root,
                event: ObjectEvent::ChildRemoved(_),
            }
        )));
        assert!(
            accessible.name().is_err(),
            "a closed window still serves its old button"
        );
    }
}

#[test]
fn stalled_window_keeps_one_ordered_burst_then_requests_a_fresh_tree() {
    let (send, requests) = mpsc::channel();
    let mut handlers = Handlers::new(move |request| send.send(request).unwrap());
    handlers.request_initial_tree();
    assert_eq!(requests.try_recv(), Ok(A11yRequest::Activate { epoch: 1 }));
    let mut pending = PendingPublications::default();
    let mut document = DocumentConnection::default();
    for sequence in 0..1_000 {
        assert_eq!(pending.push(publication(1, sequence)), sequence == 0);
    }
    let mut delivered = vec![];
    std::mem::take(&mut pending).deliver(&handlers, |update| {
        let sequence = update.sequence;
        document.apply(&handlers, update, |_| delivered.push(sequence));
    });
    assert_eq!(delivered, (0..MAX_PENDING as u64).collect::<Vec<_>>());
    assert_eq!(requests.try_recv(), Ok(A11yRequest::Activate { epoch: 2 }));
    assert!(requests.try_recv().is_err());

    // The producer can still be finishing the old epoch when the wake rearms.
    assert!(pending.push(publication(1, 1_000)));
    assert!(!pending.push(publication(2, 0)));
    assert!(!pending.push(publication(1, 1_001)));
    pending.deliver(&handlers, |update| {
        document.apply(&handlers, update, |tree| assert!(tree.tree.is_some()));
    });
    assert_eq!(document.applied, Some((2, 0)));
    assert!(requests.try_recv().is_err());
}
