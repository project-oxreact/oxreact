// SPDX-License-Identifier: MIT
use super::*;
use squark_types::host::{Input, KeyKind, PointerKind};
use std::collections::HashSet;

/// Runtime-owned contents and services for one private menu generation.
pub struct MenuDocument<'engine> {
    pub url: String,
    pub packed: &'static [u8],
    pub sources: ScriptSources,
    pub engine: Box<dyn DocumentEngine + 'engine>,
    pub painter: Box<dyn FramePainter + 'engine>,
}

impl fmt::Debug for MenuDocument<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MenuDocument")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

struct Installed {
    handle: ChildDocumentId,
    generation: String,
    active: bool,
}

pub(super) struct WindowMenu<'engine> {
    create: Box<dyn Fn() -> Result<MenuDocument<'engine>, DocumentError> + 'engine>,
    activate: Box<dyn Fn(String, Vec<usize>) + 'engine>,
    installed: Option<Installed>,
    // A replacement or dismissal can happen between a press and its release.
    keys: std::collections::HashMap<String, ChildDocumentId>,
    outside: HashSet<i32>,
}

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Action {
    Active {
        generation: String,
        active: bool,
    },
    Activate {
        generation: String,
        path: Vec<usize>,
    },
}

impl<'engine> DocumentRunner<'engine> {
    pub fn enable_window_menu(
        &mut self,
        create: impl Fn() -> Result<MenuDocument<'engine>, DocumentError> + 'engine,
        activate: impl Fn(String, Vec<usize>) + 'engine,
    ) {
        self.menu = Some(WindowMenu {
            create: Box::new(create),
            activate: Box::new(activate),
            installed: None,
            keys: Default::default(),
            outside: Default::default(),
        });
    }

    pub(super) fn update_window_menu(
        &mut self,
        model: serde_json::Value,
    ) -> Result<(), DocumentError> {
        let Some(menu) = self.menu.as_mut() else {
            return Ok(());
        };
        let generation = model.get("generation").and_then(|g| g.as_str());
        if menu.installed.as_ref().map(|m| m.generation.as_str()) != generation {
            if let Some(old) = menu.installed.take() {
                self.remove_child_document(old.handle);
            }
            self.realm.demand.request_frame();
            if let Some(generation) = generation {
                let doc = (self.menu.as_ref().unwrap().create)()?;
                let handle = self.add_child_document(
                    doc.url,
                    doc.packed,
                    doc.sources,
                    doc.engine,
                    doc.painter,
                    self.window_viewport,
                )?;
                self.menu.as_mut().unwrap().installed = Some(Installed {
                    handle,
                    generation: generation.into(),
                    active: false,
                });
            }
        }
        if let Some((handle, _)) = self.live_menu() {
            self.menu_call(handle, "update", Some(&model.to_string()))?;
        }
        Ok(())
    }

    pub(super) fn live_menu(&self) -> Option<(ChildDocumentId, squark_types::DocumentId)> {
        let handle = self.menu.as_ref()?.installed.as_ref()?.handle;
        Some((handle, self.child_document_id(handle)?))
    }

    // Only the trusted packed child exports this entry point. Model strings
    // are function arguments, never evaluated source.
    fn menu_call(
        &mut self,
        handle: ChildDocumentId,
        op: &str,
        data: Option<&str>,
    ) -> Result<String, DocumentError> {
        if self.child_document_id(handle).is_none() {
            return Ok(String::new());
        }
        let realm = self
            .children
            .iter_mut()
            .find(|r| r.key == handle.0)
            .unwrap();
        self.isolate.enter(realm, |scope, realm| {
            let global = scope.get_current_context().global(scope);
            let dispatch = function(scope, global, "__squarkWindowMenu")?;
            let op = v8::String::new(scope, op).ok_or_else(|| setup("menu operation"))?;
            let data =
                v8::String::new(scope, data.unwrap_or("")).ok_or_else(|| setup("menu data"))?;
            let value = call(scope, dispatch, &[op.into(), data.into()]).map_err(js_error)?;
            let value = value.to_rust_string_lossy(scope);
            realm.tasks.checkpoint_after_startup(scope);
            realm.request_frame_if_needed(scope);
            Ok(value)
        })
    }

    fn collect_menu_actions(&mut self, handle: ChildDocumentId) -> Result<(), DocumentError> {
        if self.child_document_id(handle).is_none() {
            return Ok(());
        }
        let result = self.menu_call(handle, "actions", None)?;
        let actions: Vec<Action> = serde_json::from_str(&result).map_err(setup)?;
        let Some(menu) = &mut self.menu else {
            return Ok(());
        };
        let Some(installed) = &mut menu.installed else {
            return Ok(());
        };
        for action in actions {
            match action {
                Action::Active { generation, active } if generation == installed.generation => {
                    installed.active = active
                }
                Action::Activate { generation, path } if generation == installed.generation => {
                    (menu.activate)(generation, path)
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn dismiss_menu(&mut self) -> Result<(), DocumentError> {
        if let Some((handle, _)) = self.live_menu() {
            self.menu_call(handle, "dismiss", None)?;
            self.collect_menu_actions(handle)?;
        }
        Ok(())
    }

    pub(super) fn menu_input(
        &mut self,
        task: &InputTask,
        cancelable: bool,
        coordinates: Option<&dyn squark_types::render::InputCoordinates>,
    ) -> Result<InputResult, DocumentError> {
        let discard = InputResult::discarded(task.request);
        let live = self.live_menu();
        let menu = self.menu.as_mut().unwrap();
        let active = menu.installed.as_ref().is_some_and(|m| m.active);
        if let Input::Pointer { id, kind, .. } = task.input {
            match kind {
                PointerKind::Down => {
                    menu.outside.remove(&id);
                }
                PointerKind::Up | PointerKind::Cancel if menu.outside.remove(&id) => {
                    return Ok(discard);
                }
                PointerKind::Move if menu.outside.contains(&id) => return Ok(discard),
                _ => {}
            }
        }
        let owned_key = if let Input::Key {
            kind: KeyKind::Up,
            code,
            ..
        } = &task.input
        {
            menu.keys.remove(code)
        } else {
            None
        };
        if owned_key.is_some_and(|old| live.is_none_or(|(handle, _)| handle != old)) {
            return Ok(discard);
        }
        let owned_key = owned_key.is_some();
        let Some((handle, document)) = live else {
            return self.dispatch_input(task, cancelable, coordinates);
        };
        if task.document != self.realm.document_id
            && task.document != document
            && !self
                .children
                .iter()
                .any(|child| child.document_id == task.document)
        {
            return Ok(discard);
        }
        if task.document == document {
            let result = self.dispatch_input(task, true, coordinates)?;
            self.collect_menu_actions(handle)?;
            return Ok(result);
        }
        match &task.input {
            Input::Pointer {
                kind: PointerKind::Down,
                id,
                ..
            } if active => {
                menu.outside.insert(*id);
                self.dismiss_menu()?;
                Ok(discard)
            }
            Input::Ime { .. } if active => Ok(discard),
            Input::Key {
                key,
                code,
                kind,
                composing,
                ..
            } => {
                let opener = !composing
                    && !task.modifiers.ctrl
                    && !task.modifiers.meta
                    && (key == "Alt" || key == "F10" || task.modifiers.alt);
                if !active && !owned_key {
                    if !opener || *kind == KeyKind::Up {
                        return self.dispatch_input(task, cancelable, coordinates);
                    }
                    let page = self.dispatch_input(task, true, coordinates)?;
                    if page.default_prevented {
                        return Ok(page);
                    }
                }
                let mut addressed = task.clone();
                addressed.document = document;
                addressed.target = NodeId::NONE;
                addressed.related = NodeId::NONE;
                let result = self.input_in_document(&addressed, true, None)?;
                self.collect_menu_actions(handle)?;
                if *kind == KeyKind::Down && (active || result.default_prevented) {
                    self.menu
                        .as_mut()
                        .unwrap()
                        .keys
                        .insert(code.clone(), handle);
                }
                Ok(if active || owned_key { discard } else { result })
            }
            _ => self.dispatch_input(task, cancelable, coordinates),
        }
    }
}
