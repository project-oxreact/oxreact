// SPDX-License-Identifier: MIT
//! One independently releasable native registration per accelerator. The page
//! and Rust clients share reservations, including while a portal prompt is open.
mod chord;
mod portal;
mod x11;

use chord::Chord;
use oxreact_types::native::{
    AppWindowId, ShellError, ShellReply, ShellValue, ShortcutChange, ShortcutClient, ShortcutEvent,
    ShortcutRegistration, ShortcutRequest, ShortcutState,
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use tokio::sync::watch;

type Listener = dyn Fn(ShortcutChange) + Send + Sync;
type Emit = dyn Fn(AppWindowId, ShortcutEvent) + Send + Sync;
#[derive(Clone, Copy)]
pub(crate) enum Backend {
    Portal,
    X11,
}
struct Owner {
    window: AppWindowId,
    open: Box<dyn Fn() -> bool + Send + Sync>,
    listener: Mutex<Option<Arc<Listener>>>,
}
impl Owner {
    fn notify(&self, change: ShortcutChange) {
        let listener = self.listener.lock().unwrap().clone();
        if let Some(listener) = listener {
            listener(change);
        }
    }
}
struct Registry {
    backend: Backend,
    runtime: tokio::runtime::Handle,
    released: Condvar,
    available: AtomicBool,
    owners: Mutex<Vec<Weak<Owner>>>,
    entries: Mutex<HashMap<String, Arc<Binding>>>,
    emit: Arc<Emit>,
}
pub(crate) struct Service {
    registry: Arc<Registry>,
    monitor: Option<tokio::task::JoinHandle<()>>,
}
impl Service {
    pub(crate) fn new(
        backend: Backend,
        emit: impl Fn(AppWindowId, ShortcutEvent) + Send + Sync + 'static,
    ) -> Option<Arc<Self>> {
        let runtime = oxreact_native::shared_runtime()?;
        let registry = Arc::new(Registry {
            backend,
            runtime: runtime.clone(),
            released: Condvar::new(),
            available: AtomicBool::new(matches!(backend, Backend::X11)),
            owners: Mutex::default(),
            entries: Mutex::default(),
            emit: Arc::new(emit),
        });
        let monitor = matches!(backend, Backend::Portal)
            .then(|| runtime.spawn(portal::monitor(Arc::downgrade(&registry))));
        Some(Arc::new(Self { registry, monitor }))
    }
    pub(crate) fn client(
        &self,
        window: AppWindowId,
        open: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Arc<dyn ShortcutClient> {
        let owner = Arc::new(Owner {
            window,
            open: Box::new(open),
            listener: Mutex::default(),
        });
        let mut owners = self.registry.owners.lock().unwrap();
        owners.retain(|o| o.strong_count() != 0);
        owners.push(Arc::downgrade(&owner));
        Arc::new(Client {
            owner,
            registry: Arc::downgrade(&self.registry),
        })
    }
    pub(crate) fn retire(&self, window: AppWindowId) {
        self.registry
            .cancel_where(|b| b.owner.upgrade().is_none_or(|o| o.window == window));
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        if let Some(monitor) = self.monitor.take() {
            monitor.abort();
        }
        let entries = self.registry.entries.lock().unwrap();
        self.registry.available.store(false, Ordering::Release);
        for binding in entries.values() {
            binding.cancel.send_replace(true);
        }
        let _ = self.registry.released.wait_timeout_while(
            entries,
            std::time::Duration::from_secs(5),
            |entries| !entries.is_empty(),
        );
    }
}

impl Registry {
    fn set_available(&self, available: bool) {
        if self.available.swap(available, Ordering::AcqRel) != available {
            let owners: Vec<_> = self
                .owners
                .lock()
                .unwrap()
                .iter()
                .filter_map(Weak::upgrade)
                .collect();
            for owner in owners {
                owner.notify(ShortcutChange::Availability);
            }
        }
    }
    fn cancel_where(&self, f: impl Fn(&Binding) -> bool) {
        for binding in self.entries.lock().unwrap().values().filter(|b| f(b)) {
            binding.cancel.send_replace(true);
        }
    }
}
struct Client {
    registry: Weak<Registry>,
    owner: Arc<Owner>,
}
impl Drop for Client {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            registry.cancel_where(|b| b.owner.ptr_eq(&Arc::downgrade(&self.owner)));
        }
    }
}
impl ShortcutClient for Client {
    fn available(&self) -> bool {
        (self.owner.open)()
            && self
                .registry
                .upgrade()
                .is_some_and(|r| r.available.load(Ordering::Acquire))
    }
    fn listen(&self, receiver: Box<Listener>) {
        *self.owner.listener.lock().unwrap() = Some(Arc::from(receiver));
    }
    fn request(&self, request: ShortcutRequest, reply: ShellReply) {
        let Some(registry) = self.registry.upgrade().filter(|_| (self.owner.open)()) else {
            return reply(Err(ShellError::Unsupported));
        };
        let accelerator = match &request {
            ShortcutRequest::Register { accelerator, .. }
            | ShortcutRequest::IsRegistered(accelerator)
            | ShortcutRequest::Unregister(accelerator) => accelerator,
        };
        let chord = match Chord::parse(accelerator) {
            Ok(c) => c,
            Err(e) => return reply(Err(ShellError::Failed(e))),
        };
        let mut entries = registry.entries.lock().unwrap();
        let owner = Arc::downgrade(&self.owner);
        let owned = entries
            .get(&chord.trigger)
            .filter(|b| b.owner.ptr_eq(&owner));
        match request {
            ShortcutRequest::IsRegistered(_) => {
                let active = owned.is_some_and(|b| {
                    !*b.cancel.borrow()
                        && b.state
                            .lock()
                            .unwrap()
                            .registration
                            .trigger_description
                            .is_some()
                });
                drop(entries);
                reply(Ok(ShellValue::ShortcutRegistered(active)));
            }
            ShortcutRequest::Unregister(_) => {
                if let Some(b) = owned {
                    b.state.lock().unwrap().removals.push(reply);
                    b.cancel.send_replace(true);
                } else {
                    drop(entries);
                    reply(Ok(ShellValue::Done));
                }
            }
            ShortcutRequest::Register {
                accelerator,
                description,
            } => {
                if !registry.available.load(Ordering::Acquire) {
                    drop(entries);
                    return reply(Err(ShellError::Unsupported));
                }
                if entries.contains_key(&chord.trigger) {
                    drop(entries);
                    return reply(Err(ShellError::Failed(
                        "accelerator already registered or pending".into(),
                    )));
                }
                static NEXT: AtomicU64 = AtomicU64::new(1);
                let (cancel, cancellation) = watch::channel(false);
                let registration = ShortcutRegistration {
                    id: NEXT.fetch_add(1, Ordering::Relaxed),
                    accelerator,
                    trigger_description: None,
                };
                let binding = Arc::new(Binding {
                    owner,
                    emit: registry.emit.clone(),
                    cancel,
                    state: Mutex::new(State {
                        registration,
                        pending: Some(reply),
                        removals: Vec::new(),
                    }),
                });
                entries.insert(chord.trigger.clone(), binding.clone());
                drop(entries);
                let runtime = registry.runtime.clone();
                runtime.spawn(async move {
                    let result = match registry.backend {
                        Backend::Portal => {
                            portal::run(&chord, &description, &binding, cancellation).await
                        }
                        Backend::X11 => x11::run(&chord, &binding, cancellation).await,
                    };
                    let mut entries = registry.entries.lock().unwrap();
                    entries.remove(&chord.trigger);
                    if entries.is_empty() {
                        registry.released.notify_all();
                    }
                    drop(entries);
                    binding.finish(result);
                });
            }
        }
    }
}
struct State {
    registration: ShortcutRegistration,
    pending: Option<ShellReply>,
    removals: Vec<ShellReply>,
}
struct Binding {
    owner: Weak<Owner>,
    emit: Arc<Emit>,
    cancel: watch::Sender<bool>,
    state: Mutex<State>,
}
impl Binding {
    fn bound(&self, trigger: Option<String>) {
        if *self.cancel.borrow() {
            return;
        }
        let (registration, reply) = {
            let mut state = self.state.lock().unwrap();
            state.registration.trigger_description = trigger.filter(|s| !s.is_empty());
            (state.registration.clone(), state.pending.take())
        };
        if let Some(reply) = reply {
            reply(Ok(ShellValue::Shortcut(registration)));
        } else {
            self.emit(ShortcutState::Changed);
        }
    }
    fn emit(&self, kind: ShortcutState) {
        if kind != ShortcutState::Closed && *self.cancel.borrow() {
            return;
        }
        if let Some(owner) = self.owner.upgrade().filter(|o| (o.open)()) {
            let registration = self.state.lock().unwrap().registration.clone();
            let event = ShortcutEvent {
                registration,
                state: kind,
            };
            owner.notify(ShortcutChange::Event(event.clone()));
            (self.emit)(owner.window, event);
        }
    }
    fn finish(&self, result: Result<(), String>) {
        let (pending, removals) = {
            let mut state = self.state.lock().unwrap();
            (state.pending.take(), std::mem::take(&mut state.removals))
        };
        if let Some(reply) = pending {
            reply(Err(ShellError::Failed(
                result
                    .err()
                    .unwrap_or_else(|| "shortcut registration canceled".into()),
            )));
        } else {
            self.emit(ShortcutState::Closed);
        }
        for reply in removals {
            reply(Ok(ShellValue::Done));
        }
    }
}

#[cfg(test)]
mod tests;
