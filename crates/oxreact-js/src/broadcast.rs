// SPDX-License-Identifier: MIT

use crate::{
    bindings::{set, string, unsigned},
    clone_value::{self, Message},
    context_slots::ContextSlots,
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, Weak},
};
use v8::{Function, FunctionCallbackArguments, Global, Local, Object, PinScope, ReturnValue};

/// One broker per app. Windows, frame documents and dedicated workers share it.
#[derive(Clone, Default, Debug)]
pub(crate) struct BroadcastHub(Arc<Mutex<Hub>>);

#[derive(Default, Debug)]
struct Hub {
    next: u32,
    channels: BTreeMap<u32, Subscription>,
}

#[derive(Debug, PartialEq)]
enum Topic {
    Channel(String),
    Storage(Option<usize>),
    Database,
}

type Subscription = (url::Origin, Topic, Weak<Mutex<Inbox>>);

#[derive(Default)]
struct Inbox {
    wake: Option<Box<dyn Fn() + Send + Sync>>,
    messages: VecDeque<(u32, Packet)>,
}

enum Packet {
    Message(Arc<Message>),
    Database(crate::idb_coordinator::Notice),
}

#[derive(Clone, Debug)]
pub(crate) struct Signal {
    pub id: u32,
    inbox: Weak<Mutex<Inbox>>,
}
impl Signal {
    pub(crate) fn send(&self, kind: &'static str, name: &[u16], number: u32, version: Option<f64>) {
        if let Some(inbox) = self.inbox.upgrade() {
            inbox.lock().unwrap().push(
                self.id,
                Packet::Database(crate::idb_coordinator::Notice {
                    kind,
                    name: name.into(),
                    number,
                    version,
                }),
            );
        }
    }
}
impl Inbox {
    fn push(&mut self, id: u32, packet: Packet) {
        self.messages.push_back((id, packet));
        if self.messages.len() == 1
            && let Some(wake) = &self.wake
        {
            wake();
        }
    }
}
pub(crate) fn signal(scope: &mut PinScope<'_, '_>, callback: Local<'_, Function>) -> Signal {
    let id = subscribe(scope, Topic::Database, callback);
    Signal {
        id,
        inbox: Arc::downgrade(&scope.context_slot::<State>().unwrap().inbox),
    }
}

struct State {
    origin: url::Origin,
    hub: BroadcastHub,
    inbox: Arc<Mutex<Inbox>>,
    callbacks: BTreeMap<u32, Global<Function>>,
}

impl Drop for State {
    fn drop(&mut self) {
        let mut hub = self.hub.0.lock().unwrap();
        for id in self.callbacks.keys() {
            hub.channels.remove(id);
        }
    }
}

pub(crate) fn install(
    scope: &mut PinScope<'_, '_>,
    host: Local<'_, Object>,
    origin: url::Origin,
    hub: BroadcastHub,
) -> Option<()> {
    scope.set_context_slot(State {
        origin,
        hub,
        inbox: Default::default(),
        callbacks: Default::default(),
    });
    for (name, func) in [
        ("channelOpen", Function::new(scope, open)),
        ("channelPost", Function::new(scope, post)),
        ("channelClose", Function::new(scope, close)),
    ] {
        set(scope, host, name, func?.into())?;
    }
    Some(())
}

fn open(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut rv: ReturnValue<'_>,
) {
    let (Some(name), Ok(f)) = (
        string(scope, args.get(0)),
        Local::<Function>::try_from(args.get(1)),
    ) else {
        return;
    };
    rv.set_uint32(subscribe(scope, Topic::Channel(name), f));
}

pub(crate) fn storage_listener(
    scope: &mut PinScope<'_, '_>,
    session: Option<usize>,
    f: Local<'_, Function>,
) -> u32 {
    subscribe(scope, Topic::Storage(session), f)
}
fn subscribe(scope: &mut PinScope<'_, '_>, topic: Topic, f: Local<'_, Function>) -> u32 {
    let callback = Global::new(scope, f);
    let state = scope.context_slot_mut::<State>().unwrap();
    let mut hub = state.hub.0.lock().unwrap();
    hub.next = hub
        .next
        .checked_add(1)
        .expect("broadcast channel IDs exhausted");
    let id = hub.next;
    hub.channels.insert(
        id,
        (state.origin.clone(), topic, Arc::downgrade(&state.inbox)),
    );
    state.callbacks.insert(id, callback);
    id
}

fn close(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue<'_>) {
    let Some(id) = unsigned(args.get(0)) else {
        return;
    };
    let state = scope.context_slot_mut::<State>().unwrap();
    if state.callbacks.remove(&id).is_some() {
        state.hub.0.lock().unwrap().channels.remove(&id);
    }
}

fn post(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue<'_>) {
    let Some(id) = unsigned(args.get(0)) else {
        return;
    };
    let state = scope.context_slot::<State>().unwrap();
    let own = state.callbacks.contains_key(&id)
        && state
            .hub
            .0
            .lock()
            .unwrap()
            .channels
            .get(&id)
            .is_some_and(|(_, topic, _)| matches!(topic, Topic::Channel(_)));
    if own {
        publish(scope, id, args.get(1));
    }
}

pub(crate) fn publish(scope: &mut PinScope<'_, '_>, id: u32, data: Local<'_, v8::Value>) {
    let empty = v8::undefined(scope).into();
    let Some(message) = clone_value::serialize_message(scope, data, empty).map(Arc::new) else {
        return;
    };
    let state = scope.context_slot::<State>().unwrap();
    let hub = state.hub.0.lock().unwrap();
    let Some((origin, name, _)) = hub.channels.get(&id) else {
        return;
    };
    for (&peer, (o, n, inbox)) in &hub.channels {
        if peer != id
            && o == origin
            && n == name
            && let Some(inbox) = inbox.upgrade()
        {
            inbox
                .lock()
                .unwrap()
                .push(peer, Packet::Message(message.clone()));
        }
    }
}

pub(crate) fn set_waker(scope: &mut PinScope<'_, '_>, wake: impl Fn() + Send + Sync + 'static) {
    if let Some(s) = scope.context_slot::<State>() {
        let mut inbox = s.inbox.lock().unwrap();
        if !inbox.messages.is_empty() {
            wake();
        }
        inbox.wake = Some(Box::new(wake));
    }
}
pub(crate) fn pending(scope: &PinScope<'_, '_>) -> bool {
    scope
        .context_slot::<State>()
        .is_some_and(|s| !s.inbox.lock().unwrap().messages.is_empty())
}

/// Deliver one queued event. A closed channel discards even a queued message.
pub(crate) fn dispatch(scope: &mut PinScope<'_, '_>) -> bool {
    let Some(state) = scope.context_slot::<State>() else {
        return false;
    };
    let Some((id, message)) = state.inbox.lock().unwrap().messages.pop_front() else {
        return false;
    };
    let Some(callback) = state.callbacks.get(&id).cloned() else {
        return true;
    };
    let origin = state.origin.ascii_serialization();
    let message = match message {
        Packet::Message(message) => message,
        Packet::Database(n) => {
            let kind = v8::String::new(scope, n.kind).unwrap().into();
            let name = crate::bindings::two_byte(scope, &n.name).unwrap().into();
            let number = v8::Integer::new_from_unsigned(scope, n.number).into();
            let version = n
                .version
                .map(|v| v8::Number::new(scope, v).into())
                .unwrap_or_else(|| v8::null(scope).into());
            let callback = Local::new(scope, callback);
            if let Err(error) =
                crate::task_loop::call(scope, callback, &[kind, name, number, version])
            {
                eprintln!("oxreact-js: {error}");
            }
            return true;
        }
    };
    let data = clone_value::deserialize_message(scope, Arc::unwrap_or_clone(message));
    let event = if data.is_some() {
        "message"
    } else {
        "messageerror"
    };
    let kind = v8::String::new(scope, event).unwrap().into();
    let data = data.unwrap_or_else(|| v8::null(scope).into());
    let origin = v8::String::new(scope, &origin).unwrap().into();
    let callback = Local::new(scope, callback);
    if let Err(error) = crate::task_loop::call(scope, callback, &[kind, data, origin]) {
        eprintln!("oxreact-js: {error}");
    }
    true
}
