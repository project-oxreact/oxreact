// SPDX-License-Identifier: MIT
//! Carbon and Win32 hotkeys are registered on the thread running the OS event loop.
use crate::menu::Accelerator;
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{HotKey, Modifiers},
};
use oxreact_types::{
    host::AppWindowId,
    native::{
        ShellError, ShellReply, ShellValue, ShortcutChange, ShortcutClient, ShortcutEvent,
        ShortcutRegistration, ShortcutRequest, ShortcutState,
    },
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

fn chord(input: &str) -> Result<HotKey, ShellError> {
    let accelerator = Accelerator::parse(input).map_err(ShellError::Failed)?;
    let key = accelerator
        .code
        .parse()
        .map_err(|_| ShellError::Failed(format!("unsupported global shortcut {input:?}")))?;
    let mut mods = Modifiers::empty();
    mods.set(Modifiers::SHIFT, accelerator.modifiers.shift);
    mods.set(Modifiers::CONTROL, accelerator.modifiers.ctrl);
    mods.set(Modifiers::ALT, accelerator.modifiers.alt);
    mods.set(Modifiers::META, accelerator.modifiers.meta);
    Ok(HotKey::new(Some(mods), key))
}

type Listener = dyn Fn(ShortcutChange) + Send + Sync;
type Route = dyn Fn(Message) -> Result<(), Message> + Send + Sync;

pub(crate) struct Service {
    route: Box<Route>,
}
pub(crate) struct Owner {
    window: AppWindowId,
    open: Box<dyn Fn() -> bool + Send + Sync>,
    listener: Mutex<Option<Arc<Listener>>>,
    service: Weak<Service>,
}
pub(crate) enum Message {
    Request(Weak<Owner>, ShortcutRequest, ShellReply),
    Release(Weak<Owner>),
    Key(GlobalHotKeyEvent),
}

struct Client(Arc<Owner>);
impl ShortcutClient for Client {
    fn available(&self) -> bool {
        self.0.service.strong_count() > 0 && (self.0.open)()
    }
    fn listen(&self, receiver: Box<Listener>) {
        *self.0.listener.lock().unwrap() = Some(receiver.into());
    }
    fn request(&self, req: ShortcutRequest, reply: ShellReply) {
        let Some(svc) = self.0.service.upgrade().filter(|_| (self.0.open)()) else {
            return reply(Err(ShellError::Unsupported));
        };
        if let Err(Message::Request(_, _, reply)) =
            (svc.route)(Message::Request(Arc::downgrade(&self.0), req, reply))
        {
            reply(Err(ShellError::Unsupported));
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if let Some(svc) = self.0.service.upgrade() {
            let _ = (svc.route)(Message::Release(Arc::downgrade(&self.0)));
        }
    }
}
impl Service {
    pub(crate) fn client(
        self: &Arc<Self>,
        window: AppWindowId,
        open: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Arc<dyn ShortcutClient> {
        Arc::new(Client(Arc::new(Owner {
            window,
            open: Box::new(open),
            listener: Mutex::default(),
            service: Arc::downgrade(self),
        })))
    }
}

struct Binding {
    owner: Weak<Owner>,
    key: HotKey,
    registration: ShortcutRegistration,
}
trait Registrar {
    fn register(
        &self,
        key: &mut HotKey,
        sequence: u64,
        entries: &HashMap<u32, Binding>,
    ) -> Result<(), ShellError>;
    fn unregister(&self, key: HotKey) -> Result<(), ShellError>;
}
impl Registrar for GlobalHotKeyManager {
    fn register(
        &self,
        key: &mut HotKey,
        sequence: u64,
        entries: &HashMap<u32, Binding>,
    ) -> Result<(), ShellError> {
        platform::register(self, key, sequence, entries)
    }
    fn unregister(&self, key: HotKey) -> Result<(), ShellError> {
        GlobalHotKeyManager::unregister(self, key).map_err(os_error)
    }
}

pub(crate) struct Controller {
    pub(crate) service: Arc<Service>,
    manager: Box<dyn Registrar>,
    entries: HashMap<u32, Binding>,
    next: u64,
}
impl Controller {
    pub(crate) fn new(
        route: impl Fn(Message) -> Result<(), Message> + Send + Sync + 'static,
    ) -> Option<Self> {
        let manager = GlobalHotKeyManager::new().ok()?;
        let service = Arc::new(Service {
            route: Box::new(route),
        });
        // The crate installs one process-wide handler. Refresh the weak route when
        // the event loop is recreated, without retaining its proxy after teardown.
        static CURRENT: Mutex<Weak<Service>> = Mutex::new(Weak::new());
        *CURRENT.lock().unwrap() = Arc::downgrade(&service);
        GlobalHotKeyEvent::set_event_handler(Some(|event| {
            let service = CURRENT.lock().unwrap().upgrade();
            if let Some(svc) = service {
                let _ = (svc.route)(Message::Key(event));
            }
        }));
        Some(Self {
            service,
            manager: Box::new(manager),
            entries: HashMap::new(),
            next: 0,
        })
    }

    pub(crate) fn handle(&mut self, message: Message, emit: impl Fn(AppWindowId, ShortcutEvent)) {
        match message {
            Message::Request(owner, request, reply) => {
                reply(self.request(owner, request, &emit));
            }
            Message::Release(owner) => self.release_where(|b| b.owner.ptr_eq(&owner)),
            Message::Key(event) => {
                if let Some(binding) = self.entries.values().find(|b| b.key.id() == event.id) {
                    let state = match event.state {
                        HotKeyState::Pressed => ShortcutState::Pressed,
                        HotKeyState::Released => ShortcutState::Released,
                    };
                    binding.emit(state, &emit);
                }
            }
        }
    }

    fn request(
        &mut self,
        owner: Weak<Owner>,
        request: ShortcutRequest,
        emit: &impl Fn(AppWindowId, ShortcutEvent),
    ) -> Result<ShellValue, ShellError> {
        if !owner.upgrade().is_some_and(|o| (o.open)()) {
            return Err(ShellError::Unsupported);
        }
        let accelerator = match &request {
            ShortcutRequest::IsRegistered(a)
            | ShortcutRequest::Unregister(a)
            | ShortcutRequest::Register { accelerator: a, .. } => a,
        };
        let mut key = chord(accelerator)?;
        let canonical = key.id();
        let owned = self
            .entries
            .get(&canonical)
            .is_some_and(|b| b.owner.ptr_eq(&owner));
        match request {
            ShortcutRequest::IsRegistered(_) => Ok(ShellValue::ShortcutRegistered(owned)),
            ShortcutRequest::Unregister(_) => {
                if owned {
                    let binding = &self.entries[&canonical];
                    self.manager.unregister(binding.key)?;
                    self.entries
                        .remove(&canonical)
                        .unwrap()
                        .emit(ShortcutState::Closed, emit);
                }
                Ok(ShellValue::Done)
            }
            ShortcutRequest::Register { accelerator, .. } => {
                if self.entries.contains_key(&canonical) {
                    return Err(ShellError::Failed(
                        "accelerator already registered or pending".into(),
                    ));
                }
                let id = self
                    .next
                    .checked_add(1)
                    .ok_or_else(|| ShellError::Failed("shortcut IDs exhausted".into()))?;
                self.manager.register(&mut key, id, &self.entries)?;
                self.next = id;
                let registration = ShortcutRegistration {
                    id,
                    accelerator,
                    trigger_description: Some(key.to_string()),
                };
                self.entries.insert(
                    canonical,
                    Binding {
                        owner,
                        key,
                        registration: registration.clone(),
                    },
                );
                Ok(ShellValue::Shortcut(registration))
            }
        }
    }
    pub(crate) fn retire(&mut self, window: AppWindowId) {
        self.release_where(|b| b.owner.upgrade().is_none_or(|o| o.window == window));
    }
    fn release_where(&mut self, matches: impl Fn(&Binding) -> bool) {
        self.entries
            .retain(|_, b| !matches(b) || self.manager.unregister(b.key).is_err());
    }
}
impl Binding {
    fn emit(&self, state: ShortcutState, emit: &impl Fn(AppWindowId, ShortcutEvent)) {
        if let Some(owner) = self.owner.upgrade().filter(|o| (o.open)()) {
            let event = ShortcutEvent {
                registration: self.registration.clone(),
                state,
            };
            let listener = owner.listener.lock().unwrap().clone();
            if let Some(listener) = listener {
                listener(ShortcutChange::Event(event.clone()));
            }
            emit(owner.window, event);
        }
    }
}
fn os_error(error: global_hotkey::Error) -> ShellError {
    ShellError::Failed(error.to_string())
}

#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Native {
        keys: RefCell<Vec<HotKey>>,
    }
    impl Registrar for Native {
        fn register(
            &self,
            key: &mut HotKey,
            _: u64,
            _: &HashMap<u32, Binding>,
        ) -> Result<(), ShellError> {
            if *key == chord("Ctrl+F11")? {
                return Err(ShellError::Failed("reserved by another app".into()));
            }
            self.keys.borrow_mut().push(*key);
            Ok(())
        }
        fn unregister(&self, key: HotKey) -> Result<(), ShellError> {
            let mut keys = self.keys.borrow_mut();
            let index = keys.iter().position(|k| *k == key).expect("registered");
            keys.remove(index);
            Ok(())
        }
    }
    #[test]
    fn owners_conflicts_events_and_release() {
        let service = Arc::new(Service {
            route: Box::new(Err),
        });
        let owner = || {
            Arc::new(Owner {
                window: AppWindowId::PRIMARY,
                open: Box::new(|| true),
                listener: Mutex::default(),
                service: Arc::downgrade(&service),
            })
        };
        let first = owner();
        let second = owner();
        let key = "Ctrl+F10";
        let observed = RefCell::new(Vec::new());
        let emit = |_, event: ShortcutEvent| observed.borrow_mut().push(event.state);
        let register = |key: &str| ShortcutRequest::Register {
            accelerator: key.into(),
            description: String::new(),
        };
        let mut ctrl = Controller {
            service,
            manager: Box::<Native>::default(),
            entries: HashMap::new(),
            next: 0,
        };
        assert!(
            ctrl.request(Arc::downgrade(&first), register("Ctrl+F11"), &emit)
                .is_err()
        );
        let grab = ctrl
            .request(Arc::downgrade(&first), register(key), &emit)
            .unwrap();
        assert!(matches!(grab, ShellValue::Shortcut(_)));
        assert!(
            ctrl.request(Arc::downgrade(&second), register(key), &emit)
                .is_err()
        );
        assert_eq!(
            ctrl.request(
                Arc::downgrade(&second),
                ShortcutRequest::IsRegistered(key.into()),
                &emit
            ),
            Ok(ShellValue::ShortcutRegistered(false))
        );
        ctrl.request(
            Arc::downgrade(&second),
            ShortcutRequest::Unregister(key.into()),
            &emit,
        )
        .unwrap();
        for state in [HotKeyState::Pressed, HotKeyState::Released] {
            ctrl.handle(
                Message::Key(GlobalHotKeyEvent {
                    id: chord(key).unwrap().id(),
                    state,
                }),
                &emit,
            );
        }
        ctrl.request(
            Arc::downgrade(&first),
            ShortcutRequest::Unregister(key.into()),
            &emit,
        )
        .unwrap();
        assert_eq!(
            observed.into_inner(),
            [
                ShortcutState::Pressed,
                ShortcutState::Released,
                ShortcutState::Closed
            ]
        );
        ctrl.request(Arc::downgrade(&second), register(key), &|_, _| {})
            .unwrap();
        ctrl.retire(AppWindowId::PRIMARY);
        assert!(ctrl.entries.is_empty());
    }

    #[test]
    fn equivalent_spellings_use_one_physical_key() {
        assert_eq!(chord("Ctrl++").unwrap(), chord("Control+Shift+=").unwrap());
        assert_eq!(
            chord("CmdOrCtrl+P").unwrap(),
            chord(if cfg!(target_os = "macos") {
                "Cmd+P"
            } else {
                "Ctrl+P"
            })
            .unwrap()
        );
        assert!(chord("Ctrl+unknown").is_err());
    }
}
