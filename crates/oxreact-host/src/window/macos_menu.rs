// SPDX-License-Identifier: MIT

use std::collections::HashMap;

use super::native_menu::MenuBindings;
use muda::{
    AboutMetadata, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
    accelerator::{Accelerator, Code, Modifiers},
};
use oxreact_types::native::MenuItem as ModelItem;
use winit::event_loop::EventLoopProxy;

use super::{Event, WindowAddress};
use crate::menu::{MenuSelection, MenuState};

#[derive(Clone)]
pub(super) enum Action {
    Select(WindowAddress, MenuSelection),
    New,
    Hide,
    HideOthers,
    Quit,
}

#[derive(Default)]
pub(super) struct AppMenu {
    pub(super) owner: Option<WindowAddress>,
    installed: Option<Menu>,
    actions: HashMap<MenuId, Action>,
    bindings: MenuBindings,
}

impl AppMenu {
    pub(super) fn new(events: EventLoopProxy<Event>) -> Self {
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let _ = events.send_event(Event::MacMenu(event.id));
        }));
        Self::default()
    }

    pub(super) fn action(&self, id: &MenuId) -> Option<Action> {
        self.actions
            .get(id)
            .cloned()
            .or_else(|| Some(Action::Select(self.owner?, self.bindings.action(id)?)))
    }

    pub(super) fn set_checked(
        &self,
        owner: WindowAddress,
        selection: &MenuSelection,
        checked: bool,
    ) {
        if self.owner == Some(owner) {
            self.bindings.set_checked(selection, checked);
        }
    }

    pub(super) fn install(
        &mut self,
        name: &str,
        window: Option<(WindowAddress, &MenuState)>,
        empty: bool,
    ) -> muda::Result<()> {
        let menu = Menu::new();
        let app_name = name.replace('&', "&&");
        let app = Submenu::new(&app_name, true);
        let mut bindings = MenuBindings::default();
        let mut actions = HashMap::new();
        let metadata = AboutMetadata {
            name: Some(name.into()),
            ..Default::default()
        };
        app.append(&PredefinedMenuItem::about(
            Some(&format!("About {app_name}")),
            Some(metadata),
        ))?;
        app.append(&PredefinedMenuItem::separator())?;
        // While a window is live its page decides whether a shortcut runs.
        // At zero windows AppKit has to handle New Window and Quit itself.
        let key = |code| empty.then(|| Accelerator::new(Modifiers::META, code));
        let new = MenuItem::new("New Window", true, key(Code::KeyN));
        app.append(&new)?;
        actions.insert(new.id().clone(), Action::New);
        app.append(&PredefinedMenuItem::separator())?;
        for (title, action) in [
            (format!("Hide {app_name}"), Action::Hide),
            ("Hide Others".into(), Action::HideOthers),
        ] {
            let item = MenuItem::new(title, true, None);
            app.append(&item)?;
            actions.insert(item.id().clone(), action);
        }
        app.append(&PredefinedMenuItem::show_all(Some("Show All")))?;
        app.append(&PredefinedMenuItem::separator())?;
        let quit = MenuItem::new(format!("Quit {app_name}"), true, key(Code::KeyQ));
        app.append(&quit)?;
        actions.insert(quit.id().clone(), Action::Quit);
        menu.append(&app)?;

        if let Some((_, state)) = window
            && let Some(model) = state.model()
        {
            for (index, item) in model.items.iter().enumerate() {
                let native = bindings.build(item, state, &mut vec![index])?;
                if matches!(item, ModelItem::Submenu { .. }) {
                    menu.append(native.as_ref())?;
                } else {
                    app.append(native.as_ref())?;
                }
            }
        }
        menu.init_for_nsapp();
        self.owner = window.map(|(owner, _)| owner);
        self.actions = actions;
        self.bindings = bindings;
        self.installed = Some(menu);
        Ok(())
    }
}
