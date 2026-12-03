// SPDX-License-Identifier: MIT

//! Per-origin queues for database opens/upgrades and ordinary transactions.
//! An upgrade can wait for old connections while their transactions finish.

use crate::{
    bindings::{set, string, unsigned, utf16},
    broadcast::Signal,
    context_slots::ContextSlots,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};
use v8::{Function, FunctionCallbackArguments, Local, Object, PinScope, ReturnValue};

#[derive(Clone, Default, Debug)]
pub(crate) struct Coordinator(Arc<Mutex<HashMap<Vec<u16>, Database>>>);

#[derive(Clone, Debug)]
pub(crate) struct Notice {
    pub kind: &'static str,
    pub name: Vec<u16>,
    pub number: u32,
    pub version: Option<f64>,
}

#[derive(Default, Debug)]
struct Database {
    queues: [VecDeque<Signal>; 2],
    connections: HashMap<(u32, u32), Signal>,
    waiting: Option<Upgrade>,
}

#[derive(Debug)]
struct Upgrade {
    owner: Signal,
    unacknowledged: HashSet<(u32, u32)>,
    blocked: bool,
}

impl Database {
    fn progress(&mut self, name: &[u16]) {
        let Some(wait) = &mut self.waiting else {
            return;
        };
        if self.connections.is_empty() {
            wait.owner.send("proceed", name, 0, None);
            self.waiting = None;
        } else if wait.unacknowledged.is_empty() && !wait.blocked {
            wait.blocked = true;
            wait.owner.send("blocked", name, 0, None);
        }
    }
    fn release(&mut self, name: &[u16], lane: usize, owner: u32) {
        let queue = &mut self.queues[lane];
        let held = queue.front().is_some_and(|p| p.id == owner);
        queue.retain(|p| p.id != owner);
        if held && let Some(next) = queue.front() {
            next.send("grant", name, lane as u32, None);
        }
    }
}

struct Port {
    coordinator: Coordinator,
    signal: Signal,
}

impl Drop for Port {
    fn drop(&mut self) {
        let id = self.signal.id;
        self.coordinator.0.lock().unwrap().retain(|name, db| {
            for lane in 0..2 {
                db.release(name, lane, id);
            }
            db.connections.retain(|(owner, _), _| *owner != id);
            if db.waiting.as_ref().is_some_and(|w| w.owner.id == id) {
                db.waiting = None;
            }
            if let Some(wait) = &mut db.waiting {
                wait.unacknowledged.retain(|(owner, _)| *owner != id);
            }
            db.progress(name);
            !db.connections.is_empty() || db.queues.iter().any(|q| !q.is_empty())
        });
    }
}

pub(crate) fn install(
    scope: &mut PinScope<'_, '_>,
    host: Local<'_, Object>,
    coordinator: Coordinator,
) -> Option<()> {
    scope.set_context_slot(coordinator);
    for (name, func) in [
        ("idbWatch", Function::new(scope, watch)),
        ("idbCoordinate", Function::new(scope, coordinate)),
    ] {
        set(scope, host, name, func?.into())?;
    }
    Some(())
}

fn watch(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue<'_>) {
    let Ok(f) = Local::<Function>::try_from(args.get(0)) else {
        return;
    };
    let Some(coordinator) = scope.remove_context_slot::<Coordinator>() else {
        return;
    };
    let signal = crate::broadcast::signal(scope, f);
    scope.set_context_slot(Port {
        coordinator,
        signal,
    });
}

fn coordinate(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut rv: ReturnValue<'_>,
) {
    let (Some(action), Some(name), Some(number)) = (
        string(scope, args.get(0)),
        utf16(scope, args.get(1)),
        unsigned(args.get(2)),
    ) else {
        return;
    };
    let version = args
        .get(3)
        .is_number()
        .then(|| args.get(3).number_value(scope))
        .flatten();
    let Some(port) = scope.context_slot::<Port>() else {
        return;
    };
    let mut registry = port.coordinator.0.lock().unwrap();
    let db = registry.entry(name.clone()).or_default();
    let id = port.signal.id;
    let key = (id, number);
    match action.as_str() {
        "acquire" if number < 2 => {
            let queue = &mut db.queues[number as usize];
            if !queue.iter().any(|p| p.id == id) {
                queue.push_back(port.signal.clone());
            }
            rv.set_bool(queue.front().is_some_and(|p| p.id == id));
        }
        "release" if number < 2 => db.release(&name, number as usize, id),
        "connect" => {
            db.connections.insert(key, port.signal.clone());
        }
        "disconnect" | "ack" => {
            if action == "disconnect" {
                db.connections.remove(&key);
            }
            if let Some(w) = &mut db.waiting {
                w.unacknowledged.remove(&key);
            }
            db.progress(&name);
        }
        "upgrade" if db.queues[0].front().is_some_and(|p| p.id == id) => {
            if db.connections.is_empty() {
                rv.set_bool(true);
                return;
            }
            db.waiting = Some(Upgrade {
                owner: port.signal.clone(),
                unacknowledged: db.connections.keys().copied().collect(),
                blocked: false,
            });
            for ((_, conn), peer) in &db.connections {
                peer.send("versionchange", &name, *conn, version);
            }
            rv.set_bool(false);
        }
        _ => {}
    }
    if db.connections.is_empty() && db.queues.iter().all(|q| q.is_empty()) {
        registry.remove(&name);
    }
}
