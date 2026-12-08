// SPDX-License-Identifier: MIT
//! AppKit and Win32 own tray handles and menus on the winit thread. Only
//! commands, replies and window ownership cross the document thread boundary.
pub(crate) use super::tray_common::Delivery;
use super::tray_common::{Action, Dispatch, Emit, Listener, Owner, failed, image};
use crate::{
    menu::{Activation, MenuState},
    window::native_menu::MenuBindings,
};
use oxreact_assets::Pack;
use oxreact_types::native::{
    AppWindowId, Menu, ShellError, ShellReply, ShellValue, TrayClient, TrayEventKind, TrayGeometry,
    TrayOptions, TrayRequest, TrayUpdate,
};
use std::{
    collections::HashMap,
    sync::{Arc, Weak, atomic::Ordering},
};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent, TrayIconId,
};

pub(crate) enum Command {
    Request(Arc<Owner>, TrayRequest, ShellReply),
    RetireClient(u64),
    Click(TrayIconId, TrayEventKind, TrayGeometry),
}

impl Command {
    pub(crate) fn closed(self) {
        if let Self::Request(_, _, reply) = self {
            reply(Err(ShellError::Unsupported));
        }
    }
}

type SendCommand = dyn Fn(Command) + Send + Sync;
pub(crate) struct Service {
    send: Arc<SendCommand>,
}
impl Service {
    pub(crate) fn new(send: impl Fn(Command) + Send + Sync + 'static) -> Arc<Self> {
        let service = Arc::new(Self {
            send: Arc::new(send),
        });
        let send = Arc::downgrade(&service.send);
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                id,
                button,
                button_state: MouseButtonState::Down,
                position,
                rect,
            } = event
            {
                let kind = match button {
                    MouseButton::Left => TrayEventKind::Primary,
                    MouseButton::Middle => TrayEventKind::Secondary,
                    MouseButton::Right => TrayEventKind::Context,
                };
                if let Some(send) = send.upgrade() {
                    let point = position.cast::<i32>();
                    let origin = rect.position.cast::<i32>();
                    let geometry = TrayGeometry {
                        position: Some((point.x, point.y)),
                        rect: Some((origin.x, origin.y, rect.size.width, rect.size.height)),
                    };
                    send(Command::Click(id, kind, geometry));
                }
            }
        }));
        service
    }
    pub(crate) fn client(
        &self,
        window: AppWindowId,
        open: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Arc<dyn TrayClient> {
        Arc::new(Client {
            owner: Owner::new(window, open),
            send: Arc::downgrade(&self.send),
        })
    }
}
struct Client {
    owner: Arc<Owner>,
    send: Weak<SendCommand>,
}
impl TrayClient for Client {
    fn available(&self) -> bool {
        (self.owner.open)() && self.send.strong_count() != 0
    }
    fn listen(&self, listener: Box<Listener>) {
        *self.owner.listener.lock().unwrap() = Some(listener.into());
    }
    fn request(&self, request: TrayRequest, reply: ShellReply) {
        if let Some(send) = self.send.upgrade().filter(|_| (self.owner.open)()) {
            send(Command::Request(self.owner.clone(), request, reply));
        } else {
            reply(Err(ShellError::Unsupported));
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.owner.alive.store(false, Ordering::Release);
        if let Some(send) = self.send.upgrade() {
            send(Command::RetireClient(self.owner.id));
        }
    }
}

struct ItemMenu {
    menu: muda::Menu,
    bindings: MenuBindings,
    state: MenuState,
    revision: u32,
}
impl ItemMenu {
    fn new(model: Menu, revision: u32) -> Result<Self, ShellError> {
        let mut state = MenuState::default();
        state.set(Some(model));
        let menu = muda::Menu::new();
        let mut bindings = MenuBindings::for_tray();
        for (index, item) in state.model().unwrap().items.iter().enumerate() {
            let native = bindings
                .build(item, &state, &mut vec![index])
                .map_err(failed)?;
            menu.append(native.as_ref()).map_err(failed)?;
        }
        Ok(Self {
            menu,
            bindings,
            state,
            revision,
        })
    }
    fn context_menu(&self) -> Option<Box<dyn muda::ContextMenu>> {
        (!self.state.model().unwrap().items.is_empty()).then(|| Box::new(self.menu.clone()) as _)
    }
    fn select(&mut self, id: &muda::MenuId) -> Option<Action> {
        let selection = self.bindings.action(id)?;
        let action = self.state.resolve(&selection)?;
        if let Some(value) = self.state.checked(&selection) {
            self.bindings.set_checked(&selection, value);
        }
        Some(match action {
            Activation::Command(command) => Action::Event(
                TrayEventKind::Menu {
                    command,
                    revision: self.revision,
                },
                TrayGeometry::default(),
            ),
            role => Action::Role(role),
        })
    }
}
fn icon(pack: &Pack, path: Option<&str>) -> Result<Icon, ShellError> {
    let rgba = image(pack, path).map_err(failed)?;
    let (w, h) = rgba.dimensions();
    Icon::from_rgba(rgba.into_raw(), w, h).map_err(failed)
}
fn build(icon: Icon, tooltip: &str, menu: &ItemMenu) -> Result<TrayIcon, ShellError> {
    let mut builder = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip(tooltip)
        .with_menu_on_left_click(false);
    if let Some(menu) = menu.context_menu() {
        builder = builder.with_menu(menu);
    }
    builder.build().map_err(failed)
}

struct Item {
    id: String,
    owner: Weak<Owner>,
    native: TrayIcon,
    menu: ItemMenu,
    dispatch: Dispatch,
}
impl Item {
    fn update(&mut self, pack: &Pack, update: TrayUpdate) -> Result<(), ShellError> {
        let image = update
            .icon
            .as_deref()
            .map(|path| icon(pack, Some(path)))
            .transpose()?;
        let menu = update
            .menu
            .map(|model| {
                ItemMenu::new(
                    model,
                    self.menu
                        .revision
                        .checked_add(1)
                        .ok_or_else(|| failed("tray revision exhausted"))?,
                )
            })
            .transpose()?;
        match (image, update.tooltip) {
            (Some(icon), Some(tip)) => {
                // Both setters can fail independently on Windows. Publish a replacement
                // only after the shell accepts all fields; queued clicks have a fresh ID.
                self.native = build(icon, &tip, menu.as_ref().unwrap_or(&self.menu))?;
                if let Some(menu) = menu {
                    self.menu = menu;
                }
                return Ok(());
            }
            (Some(icon), None) => self.native.set_icon(Some(icon)).map_err(failed)?,
            (None, Some(tip)) => self.native.set_tooltip(Some(tip)).map_err(failed)?,
            (None, None) => {}
        }
        if let Some(menu) = menu {
            self.native.set_menu(menu.context_menu());
            self.menu = menu;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Items {
    live: HashMap<u64, Item>,
    next: u64,
}
impl Items {
    pub(crate) fn retire(&mut self, window: AppWindowId) {
        self.live
            .retain(|_, item| item.owner.upgrade().is_some_and(|o| o.window != window));
    }
    pub(crate) fn menu_event(&mut self, id: &muda::MenuId) -> bool {
        for item in self.live.values_mut() {
            if let Some(action) = item.menu.select(id) {
                (item.dispatch)(action);
                return true;
            }
        }
        false
    }
    pub(crate) fn command(&mut self, cmd: Command, pack: &Pack, emit: Emit) {
        match cmd {
            Command::Request(owner, request, reply) => {
                reply(self.request(pack, &owner, request, emit))
            }
            Command::RetireClient(id) => self
                .live
                .retain(|_, i| i.owner.upgrade().is_some_and(|o| o.id != id)),
            Command::Click(id, kind, geometry) => {
                if let Some(item) = self.live.values().find(|i| i.native.id() == &id) {
                    (item.dispatch)(Action::Event(kind, geometry));
                }
            }
        }
    }
    fn request(
        &mut self,
        pack: &Pack,
        owner: &Arc<Owner>,
        request: TrayRequest,
        emit: Emit,
    ) -> Result<ShellValue, ShellError> {
        if !owner.alive.load(Ordering::Acquire) || !(owner.open)() {
            return Err(failed("tray owner closed"));
        }
        match request {
            TrayRequest::Create(TrayOptions {
                id,
                icon: path,
                tooltip,
                menu,
            }) => {
                if id.is_empty() || self.live.values().any(|i| i.id == id) {
                    return Err(failed("empty or duplicate tray id"));
                }
                let handle = self
                    .next
                    .checked_add(1)
                    .ok_or_else(|| failed("tray handles exhausted"))?;
                let menu = ItemMenu::new(menu, 1)?;
                let native = build(icon(pack, path.as_deref())?, &tooltip, &menu)?;
                let dispatch = owner.dispatch(handle, id.clone(), emit);
                self.live.insert(
                    handle,
                    Item {
                        id,
                        owner: Arc::downgrade(owner),
                        native,
                        menu,
                        dispatch,
                    },
                );
                self.next = handle;
                Ok(ShellValue::TrayHandle(handle))
            }
            TrayRequest::Update(handle, update) => {
                self.owned(handle, owner)?.update(pack, update)?;
                Ok(ShellValue::Done)
            }
            TrayRequest::Remove(handle) => {
                self.owned(handle, owner)?;
                self.live.remove(&handle);
                Ok(ShellValue::Done)
            }
        }
    }
    fn owned(&mut self, handle: u64, owner: &Arc<Owner>) -> Result<&mut Item, ShellError> {
        self.live
            .get_mut(&handle)
            .filter(|i| i.owner.ptr_eq(&Arc::downgrade(owner)))
            .ok_or_else(|| failed("unknown tray item for this owner"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn retired_realm_commands_do_not_create_a_native_item() {
        let (send, commands) = mpsc::channel();
        let service = Service {
            send: Arc::new(move |cmd| send.send(cmd).unwrap()),
        };
        let client = service.client(AppWindowId::PRIMARY, || true);
        let (reply, replies) = mpsc::channel();
        client.request(
            TrayRequest::Create(TrayOptions::default()),
            Box::new(move |r| reply.send(r).unwrap()),
        );
        drop(client);
        let mut items = Items::default();
        let pack = crate::icon::tests::icon_pack();
        for cmd in commands.try_iter() {
            items.command(
                cmd,
                &pack,
                Arc::new(|_, _| panic!("closed realm received a tray event")),
            );
        }
        assert_eq!(
            replies.try_recv().unwrap(),
            Err(failed("tray owner closed"))
        );
        assert!(items.live.is_empty());
    }

    // Windows permits unattached HMENUs on a test thread. AppKit exercises
    // the same routing on the main thread in the desktop fixture.
    #[cfg(windows)]
    #[test]
    fn stale_and_document_menu_ids_cannot_select_a_tray_command() {
        use oxreact_types::native::MenuItem;
        let model = || Menu {
            items: vec![MenuItem::command("shared", "Tray command")],
        };
        let old = ItemMenu::new(model(), 1).unwrap();
        let old_id = old.menu.items()[0].id().clone();
        let document = muda::MenuItem::new("Document command", true, None);
        let mut current = ItemMenu::new(model(), 2).unwrap();
        assert!(current.select(&old_id).is_none());
        assert!(current.select(document.id()).is_none());
        let active = current.menu.items()[0].id().clone();
        assert!(
            matches!(current.select(&active), Some(Action::Event(TrayEventKind::Menu { command, revision: 2 }, _)) if command == "shared")
        );
    }
}
