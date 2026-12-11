// SPDX-License-Identifier: MIT
//! Loopback discovery and direct CDP sessions for developer-enabled runtimes.

use std::{
    collections::BTreeMap,
    fmt, io,
    net::SocketAddr,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};

mod embedding;
mod exceptions;
pub(crate) use exceptions::ExceptionObserver;
pub(crate) mod maps;
mod page;
mod resources;
pub(crate) use page::FrameId;
mod transport;
pub use embedding::{InspectedIsolate, InspectorSession};
pub use transport::InspectorServer;

const MAX_MESSAGE: usize = 16 * 1024 * 1024;
const QUEUE_BYTES: usize = 32 * 1024 * 1024;
const QUEUE_SLOTS: usize = 2048;

#[derive(Clone, Copy, Debug)]
pub enum TargetKind {
    Window,
    Worker,
}

#[derive(Clone)]
pub struct InspectorRegistry {
    addr: SocketAddr,
    state: Arc<Mutex<RegistryState>>,
}

#[derive(Default)]
struct RegistryState {
    targets: BTreeMap<String, Arc<Target>>,
    closed: bool,
}

impl fmt::Debug for InspectorRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InspectorRegistry")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl InspectorRegistry {
    fn new(addr: SocketAddr) -> Self {
        Self {
            addr,
            state: Arc::default(),
        }
    }

    /// The caller keeps the returned registration for the isolate's lifetime.
    /// The wake callback signals its owner without waiting for it to run.
    pub fn register(
        &self,
        kind: TargetKind,
        title: String,
        url: String,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<InspectorTarget> {
        let mut random = [0; 16];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| io::Error::other("could not generate inspector target ID"))?;
        let id = format!("{:032x}", u128::from_be_bytes(random));
        let target = Arc::new(Target {
            kind,
            title,
            url,
            connection: Mutex::default(),
            wake: Box::new(wake),
            wake_pending: AtomicBool::new(false),
            signal: Arc::default(),
        });
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "inspector service closed",
            ));
        }
        match state.targets.entry(id.clone()) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(target.clone());
            }
            std::collections::btree_map::Entry::Occupied(_) => {
                return Err(io::Error::other("duplicate inspector target ID"));
            }
        }
        Ok(InspectorTarget {
            registry: self.clone(),
            id,
            target,
            pause_changed: None,
        })
    }

    fn list(&self) -> Value {
        let state = self.state.lock().unwrap();
        state.targets.iter().map(|(id, target)| {
            json!({
                "id": id,
                "type": match target.kind { TargetKind::Window => "page", TargetKind::Worker => "worker" },
                "title": target.title,
                "url": target.url,
                "webSocketDebuggerUrl": format!("ws://{}/{id}", self.addr),
                "devtoolsFrontendUrl": frontend_url(self.addr, id),
            })
        }).collect()
    }

    fn attach(&self, id: &str) -> Result<SocketSession, u16> {
        // Serialize reservation with deregistration. Nothing can attach to a retired target.
        let state = self.state.lock().unwrap();
        let target = state.targets.get(id).ok_or(404u16)?.clone();
        let mut connection = target.connection.lock().unwrap();
        if connection.is_some() {
            return Err(409);
        }
        let (incoming, commands) = MessageQueue::channel();
        let (outgoing, replies) = MessageQueue::channel();
        let (cancel, cancelled) = watch::channel(false);
        let link = Arc::new(Link {
            commands: Mutex::new(commands),
            outgoing,
            cancel,
        });
        *connection = Some(link.clone());
        drop(connection);
        drop(state);
        target.notify();
        Ok(SocketSession {
            target,
            link,
            incoming,
            replies,
            cancelled,
        })
    }
}

fn frontend_url(addr: SocketAddr, id: &str) -> String {
    format!("devtools://devtools/bundled/js_app.html?ws={addr}/{id}")
}

struct Target {
    title: String,
    url: String,
    kind: TargetKind,
    connection: Mutex<Option<Arc<Link>>>,
    wake: Box<dyn Fn() + Send + Sync>,
    wake_pending: AtomicBool,
    signal: Arc<PauseSignal>,
}

impl Target {
    fn notify(&self) {
        self.signal.wake();
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct PauseSignal {
    state: Mutex<(u64, bool)>,
    changed: Condvar,
}

impl PauseSignal {
    fn wake(&self) {
        self.state.lock().unwrap().0 += 1;
        self.changed.notify_one();
    }

    pub(crate) fn close(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_one();
    }

    fn generation(&self) -> Option<u64> {
        let (generation, closed) = *self.state.lock().unwrap();
        (!closed).then_some(generation)
    }

    fn wait(&self, generation: u64) {
        drop(
            self.changed
                .wait_while(self.state.lock().unwrap(), |state| {
                    !state.1 && state.0 == generation
                })
                .unwrap(),
        );
    }
}

pub struct InspectorTarget {
    registry: InspectorRegistry,
    id: String,
    target: Arc<Target>,
    pause_changed: Option<Box<dyn Fn(bool) + Send + Sync>>,
}

impl fmt::Debug for InspectorTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InspectorTarget")
            .field("kind", &self.target.kind)
            .field("title", &self.target.title)
            .finish_non_exhaustive()
    }
}

impl InspectorTarget {
    /// Called on the isolate thread when debugger waits begin and end.
    pub fn with_pause_listener(mut self, listener: impl Fn(bool) + Send + Sync + 'static) -> Self {
        self.pause_changed = Some(Box::new(listener));
        self
    }

    pub(crate) fn registry(&self) -> InspectorRegistry {
        self.registry.clone()
    }

    pub(crate) fn signal(&self) -> &Arc<PauseSignal> {
        &self.target.signal
    }

    pub fn frontend_url(&self) -> String {
        frontend_url(self.registry.addr, &self.id)
    }
}

impl Drop for InspectorTarget {
    fn drop(&mut self) {
        self.registry.state.lock().unwrap().targets.remove(&self.id);
        if let Some(link) = self.target.connection.lock().unwrap().take() {
            link.cancel.send_replace(true);
        }
    }
}

// Script discovery can burst into hundreds of short notifications, while one
// source or heap chunk can occupy megabytes. Bound both dimensions per client.
struct Packet {
    text: String,
    _bytes: OwnedSemaphorePermit,
}

struct MessageQueue {
    sender: mpsc::Sender<Packet>,
    budget: Arc<Semaphore>,
}

impl MessageQueue {
    fn channel() -> (Self, mpsc::Receiver<Packet>) {
        let (sender, receiver) = mpsc::channel(QUEUE_SLOTS);
        (
            Self {
                sender,
                budget: Arc::new(Semaphore::new(QUEUE_BYTES)),
            },
            receiver,
        )
    }

    fn send(&self, text: String) -> bool {
        if text.len() > MAX_MESSAGE {
            return false;
        }
        let Ok(bytes) = self
            .budget
            .clone()
            .try_acquire_many_owned(text.len() as u32)
        else {
            return false;
        };
        self.sender
            .try_send(Packet {
                text,
                _bytes: bytes,
            })
            .is_ok()
    }
}

struct Link {
    commands: Mutex<mpsc::Receiver<Packet>>,
    outgoing: MessageQueue,
    cancel: watch::Sender<bool>,
}

impl Link {
    fn reply(&self, message: String) {
        if !self.outgoing.send(message) {
            self.cancel.send_replace(true);
        }
    }
}

struct SocketSession {
    target: Arc<Target>,
    link: Arc<Link>,
    incoming: MessageQueue,
    replies: mpsc::Receiver<Packet>,
    cancelled: watch::Receiver<bool>,
}

impl Drop for SocketSession {
    fn drop(&mut self) {
        self.link.cancel.send_replace(true);
        let mut current = self.target.connection.lock().unwrap();
        if current
            .as_ref()
            .is_some_and(|link| Arc::ptr_eq(link, &self.link))
        {
            current.take();
        }
        drop(current);
        self.target.notify();
    }
}

#[cfg(test)]
mod tests;
