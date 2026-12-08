// SPDX-License-Identifier: MIT

use super::{MenuItem, MenuState, default_shortcut, role_label};
use serde_json::{Value, json};

impl MenuState {
    /// The host-owned menu document needs display data and a return address for
    /// a selection. Keep command IDs and role payloads with the dispatcher.
    pub(crate) fn presentation(&self) -> Value {
        let Some(menu) = self.menu.as_ref().filter(|menu| !menu.items.is_empty()) else {
            return Value::Null;
        };
        json!({
            // JS numbers cannot represent all u64 generations.
            "generation": self.generation.to_string(),
            "items": items(&menu.items, &mut Vec::new(), true),
        })
    }

    pub(crate) fn presented_item(
        &self,
        generation: &str,
        path: &[usize],
    ) -> Option<super::MenuSelection> {
        if generation != self.generation.to_string() {
            return None;
        }
        self.item(path)
    }
}

/// UTF-16 offset lets the document underline the exact marked character,
/// including after a supplementary character or a literal ampersand.
fn label_parts(label: &str) -> (String, Option<(usize, char)>) {
    let mut text = String::new();
    let mut mnemonic = None;
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            match chars.peek().copied() {
                Some('&') => {
                    chars.next();
                }
                Some(marked) => {
                    if mnemonic.is_none() {
                        mnemonic = Some((text.encode_utf16().count(), marked));
                    }
                    continue;
                }
                None => {}
            }
        }
        text.push(c);
    }
    (text, mnemonic)
}

fn linux_shortcut(shortcut: &str) -> String {
    shortcut
        .split('+')
        .map(|part| match part.trim().to_ascii_lowercase().as_str() {
            "commandorcontrol" | "commandorctrl" | "cmdorctrl" | "cmdorcontrol" => "Ctrl",
            _ => part.trim(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn items(model: &[MenuItem], path: &mut Vec<usize>, ancestors_enabled: bool) -> Vec<Value> {
    let mut rows = Vec::with_capacity(model.len());
    for (index, item) in model.iter().enumerate() {
        path.push(index);
        let mut row = json!({ "path": path });
        let label = match item {
            MenuItem::Submenu {
                label,
                enabled,
                items: children,
            } => {
                let enabled = ancestors_enabled && *enabled;
                row["enabled"] = json!(enabled);
                row["submenu"] = Value::Array(items(children, path, enabled));
                Some(label.as_str())
            }
            MenuItem::Command {
                label,
                enabled,
                checked,
                accelerator,
                ..
            } => {
                row["enabled"] = json!(ancestors_enabled && *enabled);
                if let Some(checked) = checked {
                    row["checked"] = json!(checked);
                }
                if let Some(shortcut) = accelerator {
                    row["accelerator"] = json!(linux_shortcut(shortcut));
                }
                Some(label.as_str())
            }
            MenuItem::Role {
                role,
                label,
                accelerator,
            } => {
                row["enabled"] = json!(ancestors_enabled);
                let shortcut = accelerator.as_deref().or_else(|| default_shortcut(role));
                if let Some(shortcut) = shortcut {
                    row["accelerator"] = json!(linux_shortcut(shortcut));
                }
                Some(label.as_deref().unwrap_or_else(|| role_label(role)))
            }
            MenuItem::Separator => {
                row["separator"] = json!(true);
                None
            }
        };
        if let Some(label) = label {
            let (text, mnemonic) = label_parts(label);
            row["label"] = json!(text);
            if let Some((offset, key)) = mnemonic {
                row["mnemonic"] = json!({ "offset": offset, "key": key });
            }
        }
        rows.push(row);
        path.pop();
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::Activation;
    use oxreact_types::native::{Menu, MenuRole};

    #[test]
    fn labels_share_one_mnemonic_and_preserve_literal_ampersands() {
        assert_eq!(
            label_parts("Save && close &"),
            ("Save & close &".into(), None)
        );
        assert_eq!(
            label_parts("🚀 && &Öffnen"),
            ("🚀 & Öffnen".into(), Some((5, 'Ö')))
        );
        assert_eq!(label_parts("&&&💡"), ("&💡".into(), Some((1, '💡'))));
    }

    #[test]
    fn presented_paths_address_only_enabled_leaves_in_the_original_window_menu() {
        let command = MenuItem::Command {
            id: "new".into(),
            label: "&New".into(),
            accelerator: Some("CmdOrCtrl++".into()),
            checked: Some(false),
            enabled: true,
        };
        let model = Menu {
            items: vec![
                MenuItem::submenu(
                    "&File",
                    vec![
                        MenuItem::Separator,
                        MenuItem::submenu("&More", vec![command.clone()]),
                    ],
                ),
                MenuItem::Submenu {
                    label: "Locked".into(),
                    enabled: false,
                    items: vec![command.clone()],
                },
                MenuItem::role(MenuRole::CloseWindow),
                command,
            ],
        };
        let mut first = MenuState::default();
        let mut second = MenuState::default();
        first.set(Some(model.clone()));
        second.set(Some(model.clone()));
        let view = first.presentation();
        let generation = view["generation"].as_str().unwrap();
        let rows = &view["items"];
        let leaf = &rows[0]["submenu"][1]["submenu"][0];
        assert_eq!(
            leaf,
            &json!({
                "label":"New", "mnemonic":{"key":"N", "offset":0}, "checked":false, "enabled":true,
                "accelerator":"Ctrl++", "path":[0,1,0]
            })
        );
        assert_eq!(
            rows[2],
            json!({"label":"Close Window","enabled":true,"accelerator":"Ctrl+W","path":[2]})
        );
        assert_eq!(rows[1]["submenu"][0]["enabled"], false);
        for path in [&[][..], &[0], &[0, 0], &[1, 0], &[0, 1, 2]] {
            assert!(first.presented_item(generation, path).is_none());
        }
        let path = serde_json::from_value::<Vec<usize>>(leaf["path"].clone()).unwrap();
        assert!(second.presented_item(generation, &path).is_none());
        let click = first.presented_item(generation, &path).unwrap();
        assert_eq!(second.resolve(&click), None);
        assert_eq!(
            first.resolve(&click),
            Some(Activation::Command("new".into()))
        );
        let updated = first.presentation();
        assert_eq!(updated["generation"], generation);
        assert_eq!(
            updated["items"][0]["submenu"][1]["submenu"][0]["checked"],
            true
        );
        assert_eq!(updated["items"][3]["checked"], false);
        first.set(Some(model));
        assert!(first.presented_item(generation, &path).is_none());
        assert_eq!(first.resolve(&click), None);
        first.set(Some(Menu::default()));
        assert!(first.presentation().is_null());
        first.set(None);
        assert!(first.presentation().is_null());
    }
}
