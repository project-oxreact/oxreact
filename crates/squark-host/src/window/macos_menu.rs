// SPDX-License-Identifier: MIT

use std::collections::HashMap;

use muda::{
    AboutMetadata, CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
    accelerator::{Accelerator, Code, Modifiers},
};
use squark_types::native::{MenuItem as ModelItem, MenuRole};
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
    bindings: Bindings,
}

#[derive(Default)]
struct Bindings {
    actions: HashMap<MenuId, Action>,
    checks: HashMap<MenuSelection, CheckMenuItem>,
}

impl AppMenu {
    pub(super) fn new(events: EventLoopProxy<Event>) -> Self {
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let _ = events.send_event(Event::MacMenu(event.id));
        }));
        Self::default()
    }

    pub(super) fn action(&self, id: &MenuId) -> Option<Action> {
        self.bindings.actions.get(id).cloned()
    }

    pub(super) fn set_checked(
        &self,
        owner: WindowAddress,
        selection: &MenuSelection,
        checked: bool,
    ) {
        if self.owner == Some(owner)
            && let Some(item) = self.bindings.checks.get(selection)
        {
            item.set_checked(checked);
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
        let mut bindings = Bindings::default();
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
        bindings.actions.insert(new.id().clone(), Action::New);
        app.append(&PredefinedMenuItem::separator())?;
        for (title, action) in [
            (format!("Hide {app_name}"), Action::Hide),
            ("Hide Others".into(), Action::HideOthers),
        ] {
            let item = MenuItem::new(title, true, None);
            app.append(&item)?;
            bindings.actions.insert(item.id().clone(), action);
        }
        app.append(&PredefinedMenuItem::show_all(Some("Show All")))?;
        app.append(&PredefinedMenuItem::separator())?;
        let quit = MenuItem::new(format!("Quit {app_name}"), true, key(Code::KeyQ));
        app.append(&quit)?;
        bindings.actions.insert(quit.id().clone(), Action::Quit);
        menu.append(&app)?;

        if let Some((owner, state)) = window
            && let Some(model) = state.model()
        {
            for (index, item) in model.items.iter().enumerate() {
                let mut path = vec![index];
                if let ModelItem::Submenu {
                    label,
                    enabled,
                    items,
                } = item
                {
                    let submenu = Submenu::new(label, *enabled);
                    append_items(&submenu, items, owner, state, &mut path, &mut bindings)?;
                    menu.append(&submenu)?;
                } else {
                    // AppKit's bar contains submenus. Keep standalone page
                    // commands reachable in the application submenu.
                    append_leaf(&app, item, owner, state, &path, &mut bindings)?;
                }
            }
        }
        menu.init_for_nsapp();
        self.owner = window.map(|(owner, _)| owner);
        self.bindings = bindings;
        self.installed = Some(menu);
        Ok(())
    }
}

fn append_items(
    parent: &Submenu,
    items: &[ModelItem],
    owner: WindowAddress,
    state: &MenuState,
    path: &mut Vec<usize>,
    bindings: &mut Bindings,
) -> muda::Result<()> {
    for (index, item) in items.iter().enumerate() {
        path.push(index);
        if let ModelItem::Submenu {
            label,
            enabled,
            items,
        } = item
        {
            let submenu = Submenu::new(label, *enabled);
            append_items(&submenu, items, owner, state, path, bindings)?;
            parent.append(&submenu)?;
        } else {
            append_leaf(parent, item, owner, state, path, bindings)?;
        }
        path.pop();
    }
    Ok(())
}

fn append_leaf(
    parent: &Submenu,
    item: &ModelItem,
    owner: WindowAddress,
    state: &MenuState,
    path: &[usize],
    bindings: &mut Bindings,
) -> muda::Result<()> {
    let (label, enabled, checked, shortcut) = match item {
        ModelItem::Command {
            label,
            enabled,
            checked,
            accelerator,
            ..
        } => (label.as_str(), *enabled, *checked, accelerator.as_deref()),
        ModelItem::Role {
            role: MenuRole::About(info),
            label,
            ..
        } => {
            let metadata = AboutMetadata {
                name: info.name.clone(),
                version: info.version.clone(),
                copyright: info.copyright.clone(),
                credits: Some(
                    [info.comments.as_deref(), info.website.as_deref()]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
                ..Default::default()
            };
            return parent.append(&PredefinedMenuItem::about(label.as_deref(), Some(metadata)));
        }
        ModelItem::Role {
            role,
            label,
            accelerator,
        } => {
            let default = match role {
                MenuRole::Undo => "Undo",
                MenuRole::Redo => "Redo",
                MenuRole::Cut => "Cut",
                MenuRole::Copy => "Copy",
                MenuRole::Paste => "Paste",
                MenuRole::SelectAll => "Select All",
                MenuRole::CloseWindow => "Close Window",
                MenuRole::Quit => "Quit",
                MenuRole::About(_) => unreachable!(),
            };
            (
                label.as_deref().unwrap_or(default),
                true,
                None,
                accelerator.as_deref(),
            )
        }
        ModelItem::Separator => return parent.append(&PredefinedMenuItem::separator()),
        ModelItem::Submenu { .. } => unreachable!("submenus are built recursively"),
    };
    let title = match shortcut {
        Some(shortcut) => format!("{label}\t{shortcut}"),
        None => label.to_owned(),
    };
    let id = if let Some(checked) = checked {
        let item = CheckMenuItem::new(title, enabled, checked, None);
        parent.append(&item)?;
        if let Some(selection) = state.item(path) {
            bindings.checks.insert(selection, item.clone());
        }
        item.id().clone()
    } else {
        let item = MenuItem::new(title, enabled, None);
        parent.append(&item)?;
        item.id().clone()
    };
    if let Some(selection) = state.item(path) {
        bindings
            .actions
            .insert(id, Action::Select(owner, selection));
    }
    Ok(())
}
