// SPDX-License-Identifier: MIT
//! Command routing for the desktop test window. The DOM retains callbacks.
//! Only enabled leaf commands can be selected by ID or accelerator.
use oxreact_compact::CompactDocument;
use oxreact_types::native::{Menu, MenuItem};
use serde_json::Value;
use winit::keyboard::ModifiersState;

use super::Result;

#[derive(Default)]
pub(in crate::desktop) struct Commands(Option<Menu>);

impl Commands {
    pub(super) fn replace(&mut self, menu: Option<Menu>) {
        self.0 = menu;
    }

    fn find(&self, matches: impl Fn(&str, Option<&str>) -> bool) -> Option<&str> {
        let mut remaining: Vec<_> = self.0.as_ref()?.items.iter().rev().collect();
        while let Some(item) = remaining.pop() {
            match item {
                MenuItem::Submenu {
                    enabled: true,
                    items,
                    ..
                } => remaining.extend(items.iter().rev()),
                MenuItem::Command {
                    enabled: true,
                    id,
                    accelerator,
                    ..
                } if matches(id, accelerator.as_deref()) => return Some(id),
                _ => {}
            }
        }
        None
    }

    pub(super) fn command(&self, id: &str) -> Result<String> {
        self.find(|key, _| key == id)
            .map(str::to_owned)
            .ok_or_else(|| format!("unknown or disabled command {id:?}"))
    }

    pub(in crate::desktop) fn key(&self, code: &str, modifiers: ModifiersState) -> Option<String> {
        self.find(|_, accel| accel.is_some_and(|s| matches_key(s, code, modifiers)))
            .map(str::to_owned)
    }
}

// Match the host accelerator parser and the primary modifier of this platform.
const PRIMARY: ModifiersState = if cfg!(target_os = "macos") {
    ModifiersState::SUPER
} else {
    ModifiersState::CONTROL
};

fn matches_key(spec: &str, code: &str, modifiers: ModifiersState) -> bool {
    let mut parts = spec.split('+').map(str::trim);
    let Some(key) = parts.next_back() else {
        return false;
    };
    let mut required = ModifiersState::empty();
    for modifier in parts {
        required |= match modifier.to_ascii_lowercase().as_str() {
            "cmdorctrl" | "cmdorcontrol" | "commandorcontrol" | "commandorctrl" => PRIMARY,
            "ctrl" | "control" => ModifiersState::CONTROL,
            "alt" | "option" | "opt" => ModifiersState::ALT,
            "shift" => ModifiersState::SHIFT,
            "super" | "meta" | "cmd" | "command" => ModifiersState::SUPER,
            _ => return false,
        };
    }
    required == modifiers
        && !key.is_empty()
        && (code.eq_ignore_ascii_case(key)
            || code
                .strip_prefix("Key")
                .or_else(|| code.strip_prefix("Digit"))
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(key)))
}

pub(in crate::desktop) fn activate(doc: &CompactDocument, id: &str) -> Result<()> {
    doc.eval(&format!(
        "__oxreact.dispatchMenu({})",
        Value::String(id.into())
    ))?;
    doc.pump()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_aliases_follow_the_platform_and_explicit_modifiers_stay_literal() {
        let (primary, other) = if cfg!(target_os = "macos") {
            (ModifiersState::SUPER, ModifiersState::CONTROL)
        } else {
            (ModifiersState::CONTROL, ModifiersState::SUPER)
        };
        for alias in [
            "CmdOrCtrl",
            "CmdOrControl",
            "CommandOrCtrl",
            "CommandOrControl",
        ] {
            let spec = format!("{alias}+S");
            assert!(matches_key(&spec, "KeyS", primary));
            assert!(!matches_key(&spec, "KeyS", other));
            assert!(!matches_key(&spec, "KeyS", primary | other));
        }
        assert!(matches_key("Ctrl+S", "KeyS", ModifiersState::CONTROL));
        assert!(!matches_key("Ctrl+S", "KeyS", ModifiersState::SUPER));
        assert!(matches_key("Cmd+S", "KeyS", ModifiersState::SUPER));
        assert!(!matches_key("Cmd+S", "KeyS", ModifiersState::CONTROL));
    }

    #[test]
    fn disabled_ancestors_block_both_activation_paths() {
        let cmd = MenuItem::command("save", "Save").with_accelerator("CmdOrCtrl+S");
        let mut commands = Commands::default();
        for enabled in [false, true] {
            commands.replace(Some(Menu {
                items: vec![MenuItem::Submenu {
                    enabled,
                    label: "File".into(),
                    items: vec![cmd.clone()],
                }],
            }));
            assert_eq!(commands.command("save").is_ok(), enabled);
            assert_eq!(commands.key("KeyS", PRIMARY).is_some(), enabled);
            assert!(
                commands
                    .key("KeyS", PRIMARY | ModifiersState::SHIFT)
                    .is_none()
            );
        }
    }
}
