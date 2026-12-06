// SPDX-License-Identifier: MIT
//! StatusNotifierItem and DBusMenu on the Linux session bus. Each item owns a
//! bus connection so closing it unregisters exactly that item from the panel.
mod item;
mod menu;
mod watcher;

use item::Item;
use squark_assets::Pack;
use squark_types::native::{
    AppWindowId, ShellError, ShellReply, ShellValue, TrayChange, TrayClient, TrayEvent,
    TrayEventKind, TrayRequest,
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{sleep, timeout},
};
use watcher::Watcher;
use zbus::Connection;

const LIMIT: Duration = Duration::from_secs(3);
pub(crate) enum Action {
    Event(TrayEventKind),
    Role(crate::menu::Activation),
}
pub(crate) enum Delivery {
    Event(TrayEvent),
    Role(crate::menu::Activation),
}
type Emit = Arc<dyn Fn(AppWindowId, Delivery) + Send + Sync>;
type Dispatch = Arc<dyn Fn(Action) + Send + Sync>;
type Listener = dyn Fn(TrayChange) + Send + Sync;
type Request = (Arc<Owner>, TrayRequest, ShellReply);
enum Retire {
    Client(u64),
    Window(AppWindowId),
}

#[derive(Default)]
struct Availability {
    present: AtomicBool,
    owners: Mutex<Vec<Weak<Owner>>>,
}
impl Availability {
    fn set(&self, available: bool) {
        if self.present.swap(available, Ordering::AcqRel) == available {
            return;
        }
        let receivers: Vec<_> = {
            let mut owners = self.owners.lock().unwrap();
            owners.retain(|weak| weak.strong_count() != 0);
            owners.iter().filter_map(Weak::upgrade).collect()
        };
        for owner in receivers {
            owner.notify(TrayChange::Availability);
        }
    }
}
struct Owner {
    id: u64,
    window: AppWindowId,
    alive: AtomicBool,
    open: Box<dyn Fn() -> bool + Send + Sync>,
    listener: Mutex<Option<Arc<Listener>>>,
}
impl Owner {
    fn notify(&self, change: TrayChange) {
        let listener = self.listener.lock().unwrap().clone();
        if let Some(listener) = listener {
            listener(change);
        }
    }
}
struct Client {
    owner: Arc<Owner>,
    requests: mpsc::WeakSender<Request>,
    retire: mpsc::UnboundedSender<Retire>,
    available: Arc<Availability>,
}
impl TrayClient for Client {
    fn available(&self) -> bool {
        (self.owner.open)() && self.available.present.load(Ordering::Acquire)
    }
    fn listen(&self, f: Box<Listener>) {
        *self.owner.listener.lock().unwrap() = Some(Arc::from(f));
        let mut watchers = self.available.owners.lock().unwrap();
        watchers.retain(|w| w.strong_count() > 0 && !w.ptr_eq(&Arc::downgrade(&self.owner)));
        watchers.push(Arc::downgrade(&self.owner));
    }
    fn request(&self, request: TrayRequest, reply: ShellReply) {
        let Some(sender) = self.requests.upgrade().filter(|_| (self.owner.open)()) else {
            reply(Err(ShellError::Unsupported));
            return;
        };
        if let Err(error) = sender.try_send((self.owner.clone(), request, reply)) {
            let (_, _, reply) = error.into_inner();
            reply(Err(failed("tray worker busy or unavailable")));
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.owner.alive.store(false, Ordering::Release);
        let _ = self.retire.send(Retire::Client(self.owner.id));
    }
}

pub(crate) struct Service {
    requests: mpsc::Sender<Request>,
    retire: mpsc::UnboundedSender<Retire>,
    available: Arc<Availability>,
    stop: Option<oneshot::Sender<()>>,
    done: Mutex<std::sync::mpsc::Receiver<()>>,
}
impl Service {
    pub(crate) fn new(
        pack: Arc<Pack>,
        title: String,
        emit: impl Fn(AppWindowId, Delivery) + Send + Sync + 'static,
    ) -> Option<Arc<Self>> {
        let runtime = squark_native::shared_runtime()?;
        let (requests, rx) = mpsc::channel(64);
        let (retire, cleanup) = mpsc::unbounded_channel();
        let (stop, shutdown) = oneshot::channel();
        let (finished, done) = std::sync::mpsc::channel();
        let available = Arc::new(Availability::default());
        let shared = available.clone();
        runtime.spawn(async move {
            let (send, watch) = watch::channel(None);
            let monitor = tokio::spawn(watcher::monitor(send));
            let mut worker = Worker {
                pack,
                title,
                emit: Arc::new(emit),
                items: HashMap::new(),
                next: 0,
                watcher: None,
            };
            tokio::select! {
                _ = shutdown => {}
                _ = worker.run(rx, cleanup, watch, shared) => {}
            }
            monitor.abort();
            drop(worker);
            let _ = finished.send(());
        });
        Some(Arc::new(Self {
            requests,
            retire,
            available,
            stop: Some(stop),
            done: Mutex::new(done),
        }))
    }
    pub(crate) fn client(
        &self,
        window: AppWindowId,
        open: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Arc<dyn TrayClient> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Arc::new(Client {
            owner: Arc::new(Owner {
                id: NEXT.fetch_add(1, Ordering::Relaxed),
                window,
                alive: true.into(),
                open: Box::new(open),
                listener: Mutex::default(),
            }),
            requests: self.requests.downgrade(),
            retire: self.retire.clone(),
            available: self.available.clone(),
        })
    }
    pub(crate) fn retire(&self, window: AppWindowId) {
        let _ = self.retire.send(Retire::Window(window));
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let _ = self.done.get_mut().unwrap().recv_timeout(LIMIT);
    }
}
fn failed(e: impl ToString) -> ShellError {
    ShellError::Failed(e.to_string())
}

struct Export {
    owner: Weak<Owner>,
    item: Item,
    bus: Option<Connection>,
}
impl Export {
    fn offline(&mut self) {
        self.item.active.store(false, Ordering::Release);
        self.bus = None;
    }
    async fn register(&mut self, watcher: &Watcher) -> Result<(), ShellError> {
        // In-flight calls on a withdrawn connection keep their own inactive flag.
        self.item.active = Arc::default();
        let bus = timeout(LIMIT, self.item.export())
            .await
            .map_err(failed)?
            .map_err(failed)?;
        watcher.register(&bus).await.map_err(failed)?;
        self.bus = Some(bus);
        self.item.active.store(true, Ordering::Release);
        Ok(())
    }
}
impl Drop for Export {
    fn drop(&mut self) {
        self.offline();
    }
}

struct Worker {
    pack: Arc<Pack>,
    title: String,
    emit: Emit,
    items: HashMap<u64, Export>,
    next: u64,
    watcher: Option<Watcher>,
}
impl Worker {
    async fn run(
        &mut self,
        mut requests: mpsc::Receiver<Request>,
        mut cleanup: mpsc::UnboundedReceiver<Retire>,
        mut watcher: watch::Receiver<Option<Watcher>>,
        available: Arc<Availability>,
    ) {
        loop {
            let retry = self.watcher.is_some() && self.items.values().any(|i| i.bus.is_none());
            tokio::select! {
                changed = watcher.changed() => {
                    if changed.is_err() { return; }
                    self.watcher = watcher.borrow_and_update().clone();
                    available.set(self.watcher.is_some());
                    for item in self.items.values_mut() { item.offline(); }
                    self.register_items().await;
                }
                Some(reason) = cleanup.recv() => {
                    self.items.retain(|_, item| item.owner.upgrade().is_some_and(|owner| match reason {
                        Retire::Window(window) => owner.window != window,
                        Retire::Client(id) => owner.id != id,
                    }));
                }
                Some((owner, request, reply)) = requests.recv() => {
                    reply(self.request(&owner, request).await);
                }
                _ = sleep(Duration::from_secs(3)), if retry => self.register_items().await,
            }
        }
    }
    async fn register_items(&mut self) {
        if let Some(watcher) = &self.watcher {
            for item in self.items.values_mut().filter(|i| i.bus.is_none()) {
                if let Err(err) = item.register(watcher).await {
                    eprintln!("squark-runtime: tray registration failed: {err:?}");
                }
            }
        }
    }
    async fn request(
        &mut self,
        owner: &Arc<Owner>,
        request: TrayRequest,
    ) -> Result<ShellValue, ShellError> {
        if !owner.alive.load(Ordering::Acquire) || !(owner.open)() {
            return Err(failed("tray owner closed"));
        }
        match request {
            TrayRequest::Create(options) => {
                let watcher = self.watcher.as_ref().ok_or(ShellError::Unsupported)?;
                if options.id.is_empty() || self.items.values().any(|e| e.item.id == options.id) {
                    return Err(failed("empty or duplicate tray id"));
                }
                self.next = self
                    .next
                    .checked_add(1)
                    .ok_or_else(|| failed("tray handles exhausted"))?;
                let handle = self.next;
                let id = options.id.clone();
                let weak = Arc::downgrade(owner);
                let emit = self.emit.clone();
                let dispatch: Dispatch = Arc::new(move |action| {
                    let Some(owner) = weak
                        .upgrade()
                        .filter(|o| o.alive.load(Ordering::Acquire) && (o.open)())
                    else {
                        return;
                    };
                    let delivery = match action {
                        Action::Role(role) => Delivery::Role(role),
                        Action::Event(kind) => {
                            let event = TrayEvent {
                                handle,
                                id: id.clone(),
                                kind,
                            };
                            owner.notify(TrayChange::Event(event.clone()));
                            Delivery::Event(event)
                        }
                    };
                    emit(owner.window, delivery);
                });
                let item = Item::new(&self.pack, &self.title, options, dispatch).map_err(failed)?;
                let mut export = Export {
                    owner: Arc::downgrade(owner),
                    item,
                    bus: None,
                };
                export.register(watcher).await?;
                if !owner.alive.load(Ordering::Acquire) || !(owner.open)() {
                    return Err(failed("tray owner closed"));
                }
                self.items.insert(handle, export);
                Ok(ShellValue::TrayHandle(handle))
            }
            TrayRequest::Update(handle, update) => {
                let item = self.owned(handle, owner)?;
                item.item
                    .update(&self.pack, update, item.bus.as_ref())
                    .await
                    .map_err(failed)?;
                Ok(ShellValue::Done)
            }
            TrayRequest::Remove(handle) => {
                self.owned(handle, owner)?;
                self.items.remove(&handle);
                Ok(ShellValue::Done)
            }
        }
    }
    fn owned(&self, handle: u64, owner: &Arc<Owner>) -> Result<&Export, ShellError> {
        self.items
            .get(&handle)
            .filter(|i| i.owner.ptr_eq(&Arc::downgrade(owner)))
            .ok_or_else(|| failed("unknown tray item for this owner"))
    }
}

#[cfg(test)]
mod tests;
