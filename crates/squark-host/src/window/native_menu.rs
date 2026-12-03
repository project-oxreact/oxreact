// SPDX-License-Identifier: MIT

use crate::menu::{MenuSelection, MenuState};
use muda::{
    AboutMetadata, CheckMenuItem, IsMenuItem, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use squark_types::native::{MenuItem as ModelItem, MenuRole};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct MenuBindings {
    actions: HashMap<MenuId, MenuSelection>,
    checks: HashMap<MenuSelection, CheckMenuItem>,
}

impl MenuBindings {
    pub(super) fn action(&self, id: &MenuId) -> Option<MenuSelection> {
        self.actions.get(id).cloned()
    }
    pub(super) fn set_checked(&self, selection: &MenuSelection, value: bool) {
        if let Some(item) = self.checks.get(selection) {
            item.set_checked(value);
        }
    }
    pub(super) fn build(
        &mut self,
        item: &ModelItem,
        state: &MenuState,
        path: &mut Vec<usize>,
    ) -> muda::Result<Box<dyn IsMenuItem>> {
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
                return Ok(Box::new(PredefinedMenuItem::about(
                    label.as_deref(),
                    Some(metadata),
                )));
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
            ModelItem::Separator => return Ok(Box::new(PredefinedMenuItem::separator())),
            ModelItem::Submenu {
                label,
                enabled,
                items,
            } => {
                let menu = Submenu::new(label, *enabled);
                for (index, child) in items.iter().enumerate() {
                    path.push(index);
                    menu.append(self.build(child, state, path)?.as_ref())?;
                    path.pop();
                }
                return Ok(Box::new(menu));
            }
        };
        let title = match shortcut {
            Some(shortcut) => format!("{label}\t{shortcut}"),
            None => label.to_owned(),
        };
        let selection = state.item(path);
        let item: Box<dyn IsMenuItem> = if let Some(checked) = checked {
            let item = CheckMenuItem::new(title, enabled, checked, None);
            if let Some(selection) = &selection {
                self.checks.insert(selection.clone(), item.clone());
            }
            Box::new(item)
        } else {
            Box::new(MenuItem::new(title, enabled, None))
        };
        if let Some(selection) = selection {
            self.actions.insert(item.id().clone(), selection);
        }
        Ok(item)
    }
}
