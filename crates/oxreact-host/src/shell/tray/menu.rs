// SPDX-License-Identifier: MIT
//! The com.canonical.dbusmenu tree. Wire IDs are never reused within one
//! exported item, so panel events from a replaced layout cannot select new items.

use super::item::Item;
use crate::menu::{MenuState, role_label};
use oxreact_types::native::{Menu, MenuItem};
use std::collections::BTreeMap;
use zbus::{
    fdo,
    object_server::SignalEmitter,
    zvariant::{OwnedValue, Value},
};

type Props = std::collections::HashMap<String, Value<'static>>;
type Layout = (i32, Props, Vec<Value<'static>>);
type WireEvent = (i32, String, OwnedValue, u32);

struct Node {
    path: Vec<usize>,
    children: Vec<i32>,
    props: Props,
}

pub(super) struct Tree {
    nodes: BTreeMap<i32, Node>,
    next: i32,
    pub revision: u32,
    state: MenuState,
}

impl Tree {
    pub fn new(menu: Menu, mut next: i32, revision: u32) -> Result<Self, String> {
        let mut nodes = BTreeMap::new();
        let children = collect(&mut nodes, &menu.items, &mut next, &mut Vec::new(), true)?;
        nodes.insert(
            0,
            Node {
                path: vec![],
                children,
                props: [("children-display".into(), "submenu".into())].into(),
            },
        );
        let mut state = MenuState::default();
        state.set(Some(menu));
        Ok(Self {
            nodes,
            next,
            revision,
            state,
        })
    }
    pub fn replacement(&self, menu: Menu) -> Result<Self, String> {
        Self::new(
            menu,
            self.next,
            self.revision
                .checked_add(1)
                .ok_or("tray revision exhausted")?,
        )
    }
    fn props(&self, id: i32, names: &[String]) -> fdo::Result<Props> {
        let n = self
            .nodes
            .get(&id)
            .ok_or_else(|| fdo::Error::InvalidArgs("unknown menu item".into()))?;
        let mut props: Props = n
            .props
            .iter()
            .filter(|(key, _)| names.is_empty() || names.contains(key))
            .map(|(key, value)| {
                (
                    key.clone(),
                    value
                        .try_clone()
                        .expect("menu properties contain no file descriptors"),
                )
            })
            .collect();
        if (names.is_empty() || names.iter().any(|p| p == "toggle-state"))
            && let Some(sel) = self.state.item(&n.path)
            && let Some(checked) = self.state.checked(&sel)
        {
            props.insert("toggle-state".into(), i32::from(checked).into());
        }
        Ok(props)
    }
    fn layout(&self, id: i32, depth: i32, names: &[String]) -> fdo::Result<Layout> {
        let props = self.props(id, names)?;
        let mut children = Vec::new();
        if depth != 0 {
            for child in &self.nodes[&id].children {
                children.push(Value::from(self.layout(
                    *child,
                    if depth < 0 { -1 } else { depth - 1 },
                    names,
                )?));
            }
        }
        Ok((id, props, children))
    }
    pub fn activate(&mut self, id: i32) -> Option<(crate::menu::Activation, Option<bool>)> {
        let selection = self.state.item(&self.nodes.get(&id)?.path)?;
        let action = self.state.resolve(&selection)?;
        Some((action, self.state.checked(&selection)))
    }
}

// DBusMenu uses underscores for mnemonics. Escape a literal underscore
// before translating the ampersand mnemonics used by the app menu template.
fn label(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '_' => out.push_str("__"),
            '&' if chars.peek() == Some(&'&') => {
                chars.next();
                out.push('&');
            }
            '&' if chars.peek().is_some() => out.push('_'),
            ch => out.push(ch),
        }
    }
    out
}
fn collect(
    nodes: &mut BTreeMap<i32, Node>,
    items: &[MenuItem],
    next: &mut i32,
    path: &mut Vec<usize>,
    enabled: bool,
) -> Result<Vec<i32>, String> {
    if path.len() > 16 {
        return Err("tray menu nests too deeply".into());
    }
    let mut children = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if nodes.len() + path.len() >= 4096 {
            return Err("too many tray menu entries".into());
        }
        let id = *next;
        *next = next.checked_add(1).ok_or("tray menu IDs exhausted")?;
        path.push(i);
        let mut props = Props::new();
        let mut descendants = vec![];
        let (title, on, shortcut) = match item {
            MenuItem::Separator => {
                props.insert("type".into(), "separator".into());
                (None, false, None)
            }
            MenuItem::Submenu {
                label,
                enabled: on,
                items,
            } => {
                props.insert("children-display".into(), "submenu".into());
                descendants = collect(nodes, items, next, path, enabled && *on)?;
                (Some(label.as_str()), *on, None)
            }
            MenuItem::Command {
                label,
                enabled,
                checked,
                accelerator,
                ..
            } => {
                if let Some(checked) = checked {
                    props.insert("toggle-type".into(), "checkmark".into());
                    props.insert("toggle-state".into(), i32::from(*checked).into());
                }
                (Some(label.as_str()), *enabled, accelerator.as_deref())
            }
            MenuItem::Role {
                role,
                label,
                accelerator,
            } => (
                Some(label.as_deref().unwrap_or_else(|| role_label(role))),
                true,
                accelerator.as_deref(),
            ),
        };
        if let Some(title) = title {
            props.insert("label".into(), label(title).into());
        }
        if let Some(shortcut) = shortcut {
            let mut parts: Vec<_> = shortcut.split('+').map(str::trim).collect();
            let mut key = parts.pop().unwrap_or("");
            if key.is_empty() && parts.last() == Some(&"") {
                parts.pop();
                key = "plus";
            }
            let mut keys: Vec<String> = parts
                .into_iter()
                .map(|k| {
                    match k.to_ascii_lowercase().as_str() {
                        "commandorcontrol" | "cmdorctrl" | "commandorctrl" | "cmdorcontrol"
                        | "ctrl" | "control" => "Control",
                        "alt" | "option" | "opt" => "Alt",
                        "shift" => "Shift",
                        "cmd" | "command" | "super" | "meta" => "Super",
                        _ => k,
                    }
                    .to_owned()
                })
                .collect();
            keys.push(key.to_owned());
            props.insert("shortcut".into(), Value::from(vec![keys]));
        }
        props.insert("enabled".into(), (enabled && on).into());
        nodes.insert(
            id,
            Node {
                path: path.clone(),
                props,
                children: descendants,
            },
        );
        path.pop();
        children.push(id);
    }
    Ok(children)
}

pub(super) struct MenuObject(pub Item);

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl MenuObject {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        vec![]
    }

    #[zbus(out_args("revision", "layout"))]
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        property_names: Vec<String>,
    ) -> fdo::Result<(u32, Layout)> {
        let data = self.0.data.lock().unwrap();
        Ok((
            data.menu.revision,
            data.menu
                .layout(parent_id, recursion_depth, &property_names)?,
        ))
    }
    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        property_names: Vec<String>,
    ) -> Vec<(i32, Props)> {
        let data = self.0.data.lock().unwrap();
        let ids = if ids.is_empty() {
            data.menu.nodes.keys().copied().collect()
        } else {
            ids
        };
        ids.into_iter()
            .filter_map(|id| Some((id, data.menu.props(id, &property_names).ok()?)))
            .collect()
    }
    fn get_property(&self, id: i32, name: String) -> fdo::Result<Value<'static>> {
        self.0
            .data
            .lock()
            .unwrap()
            .menu
            .props(id, std::slice::from_ref(&name))?
            .remove(&name)
            .or_else(|| match name.as_str() {
                "visible" => Some(true.into()),
                "type" => Some("standard".into()),
                "label" | "icon-name" | "toggle-type" | "children-display" => Some("".into()),
                "toggle-state" => Some((-1i32).into()),
                "shortcut" => Some(Vec::<Vec<String>>::new().into()),
                "icon-data" => Some(Vec::<u8>::new().into()),
                _ => None,
            })
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("unknown property {name}")))
    }
    async fn event(
        &self,
        id: i32,
        event_id: &str,
        _data: OwnedValue,
        _timestamp: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.handle(id, event_id, &emitter).await
    }
    async fn event_group(
        &self,
        events: Vec<WireEvent>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Vec<i32> {
        let mut errors = vec![];
        for (id, event, _, _) in events {
            if self.handle(id, &event, &emitter).await.is_err() {
                errors.push(id);
            }
        }
        errors
    }
    fn about_to_show(&self, id: i32) -> fdo::Result<bool> {
        self.0
            .data
            .lock()
            .unwrap()
            .menu
            .props(id, &[])
            .map(|_| false)
    }
    #[zbus(out_args("updatesNeeded", "idErrors"))]
    fn about_to_show_group(&self, ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (
            vec![],
            ids.into_iter()
                .filter(|id| self.about_to_show(*id).is_err())
                .collect(),
        )
    }
    #[zbus(signal)]
    pub async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn items_properties_updated(
        emitter: &SignalEmitter<'_>,
        updated: Vec<(i32, Props)>,
        removed: Vec<(i32, Vec<String>)>,
    ) -> zbus::Result<()>;
}

impl MenuObject {
    async fn handle(&self, id: i32, event: &str, emitter: &SignalEmitter<'_>) -> fdo::Result<()> {
        if event != "clicked" {
            return self.about_to_show(id).map(|_| ());
        }
        let checked = self.0.activate_menu(id)?;
        if let Some(checked) = checked {
            let props = [("toggle-state".into(), i32::from(checked).into())].into();
            Self::items_properties_updated(emitter, vec![(id, props)], vec![]).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_layout_and_refuses_disabled_or_retired_selections() {
        let menu = Menu {
            items: vec![
                MenuItem::Submenu {
                    label: "&File_Name".into(),
                    enabled: false,
                    items: vec![MenuItem::command("hidden", "Hidden")],
                },
                MenuItem::command("zoom", "Zoom").with_accelerator("CmdOrCtrl++"),
            ],
        };
        let mut tree = Tree::new(menu, 1, 1).unwrap();
        assert!(tree.activate(2).is_none());
        assert!(tree.layout(0, 0, &[]).unwrap().2.is_empty());
        let props = tree.props(1, &["label".into()]).unwrap();
        assert_eq!(props.len(), 1);
        assert_eq!(props["label"], Value::from("_File__Name"));
        assert_eq!(
            tree.props(3, &[]).unwrap()["shortcut"],
            Value::from(vec![vec!["Control", "plus"]])
        );
        let mut next = tree
            .replacement(Menu {
                items: vec![MenuItem::command("next", "Next")],
            })
            .unwrap();
        assert!(next.activate(3).is_none());
        assert!(
            matches!(next.activate(4),Some((crate::menu::Activation::Command(name),_)) if name=="next")
        );
    }
}
