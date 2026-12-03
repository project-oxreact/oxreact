// SPDX-License-Identifier: MIT

//! The window menu's behaviour that needs no drawing: accelerators and
//! activation.
//!
//! As in Chromium and Electron on Linux and Windows, a key goes to the page
//! first. A keydown that matches an accelerator is sent with a reply
//! channel, and the item runs only if the page did not cancel it. So
//! a terminal that handles Ctrl+C keeps it, and a menu item that duplicates
//! an editor keybinding runs once. Editing roles (undo, copy, …) register
//! no accelerators: their keys are the page's own default actions.

mod presentation;

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::Duration,
};

use serde_json::{Value, json};
use squark_js::document::{DocumentError, InputResult};
use squark_types::{
    host::{Input, InputTask, KeyKind, Modifiers},
    native::{AboutInfo, EditCommand, Menu, MenuItem, MenuRole},
};

/// What activating a menu item does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Activation {
    /// A `MenuItem::Command`: tell the modules and the page.
    Command(String),
    Edit(EditCommand),
    About(AboutInfo),
    Close,
    Quit,
}

/// A parsed accelerator: exact modifiers and a physical key
/// (`KeyboardEvent.code`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Accelerator {
    modifiers: Modifiers,
    code: String,
}

impl Accelerator {
    /// Electron's and Tauri's syntax: `CmdOrCtrl+Shift+F`, `Alt+F4`, `Ctrl+=`.
    /// `CmdOrCtrl` is Command on macOS and Control elsewhere.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("empty accelerator".into());
        }
        let (held, key): (Vec<&str>, &str) = if trimmed == "+" {
            (Vec::new(), "+")
        } else if let Some(before_plus) = trimmed.strip_suffix('+') {
            let before_plus = before_plus.trim_end();
            let Some(mods) = before_plus.strip_suffix('+') else {
                return Err(format!("unknown key \"\" in {text:?}"));
            };
            (mods.split('+').map(str::trim).collect(), "+")
        } else {
            let mut parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
            let key = parts.pop().ok_or_else(|| "empty accelerator".to_owned())?;
            (parts, key)
        };
        let mut modifiers = Modifiers::default();
        for modifier in held {
            match modifier.to_ascii_lowercase().as_str() {
                "commandorcontrol" | "commandorctrl" | "cmdorctrl" | "cmdorcontrol" => {
                    if cfg!(target_os = "macos") {
                        modifiers.meta = true;
                    } else {
                        modifiers.ctrl = true;
                    }
                }
                "control" | "ctrl" => modifiers.ctrl = true,
                "command" | "cmd" | "super" | "meta" => modifiers.meta = true,
                "alt" | "option" | "opt" => modifiers.alt = true,
                "shift" => modifiers.shift = true,
                other => return Err(format!("unknown modifier {other:?} in {text:?}")),
            }
        }
        let (code, shifted) =
            key_code(key).ok_or_else(|| format!("unknown key {key:?} in {text:?}"))?;
        modifiers.shift |= shifted;
        Ok(Self { modifiers, code })
    }

    fn matches(&self, modifiers: Modifiers, code: &str) -> bool {
        self.modifiers == modifiers && self.code == code
    }
}

/// A key name as `KeyboardEvent.code`, and whether it implies Shift (`+`,
/// `Plus`, `!` and the other shifted US-layout characters Electron accepts).
fn key_code(name: &str) -> Option<(String, bool)> {
    if name == "+" || name.eq_ignore_ascii_case("plus") {
        return Some(("Equal".into(), true));
    }
    let shifted = match name {
        ")" => Some("Digit0"),
        "!" => Some("Digit1"),
        "@" => Some("Digit2"),
        "#" => Some("Digit3"),
        "$" => Some("Digit4"),
        "%" => Some("Digit5"),
        "^" => Some("Digit6"),
        "&" => Some("Digit7"),
        "*" => Some("Digit8"),
        "(" => Some("Digit9"),
        ":" => Some("Semicolon"),
        "<" => Some("Comma"),
        "_" => Some("Minus"),
        ">" => Some("Period"),
        "?" => Some("Slash"),
        "~" => Some("Backquote"),
        "{" => Some("BracketLeft"),
        "|" => Some("Backslash"),
        "}" => Some("BracketRight"),
        "\"" => Some("Quote"),
        _ => None,
    };
    if let Some(code) = shifted {
        return Some((code.into(), true));
    }
    let mut chars = name.chars();
    if let (Some(single), None) = (chars.next(), chars.next()) {
        let code = match single {
            'a'..='z' | 'A'..='Z' => format!("Key{}", single.to_ascii_uppercase()),
            '0'..='9' => format!("Digit{single}"),
            '=' => "Equal".into(),
            '-' => "Minus".into(),
            ',' => "Comma".into(),
            '.' => "Period".into(),
            '/' => "Slash".into(),
            '\\' => "Backslash".into(),
            '[' => "BracketLeft".into(),
            ']' => "BracketRight".into(),
            ';' => "Semicolon".into(),
            '\'' => "Quote".into(),
            '`' => "Backquote".into(),
            _ => return None,
        };
        return Some((code, false));
    }
    let lower = name.to_ascii_lowercase();
    if let Some(number) = lower.strip_prefix('f')
        && let Ok(number) = number.parse::<u8>()
        && (1..=24).contains(&number)
    {
        return Some((format!("F{number}"), false));
    }
    if let Some(digit) = lower.strip_prefix("num")
        && let [digit @ b'0'..=b'9'] = digit.as_bytes()
    {
        return Some((format!("Numpad{}", *digit as char), false));
    }
    let code = match lower.as_str() {
        "space" => "Space",
        "tab" => "Tab",
        "backspace" => "Backspace",
        "delete" | "del" => "Delete",
        "insert" | "ins" => "Insert",
        "return" | "enter" => "Enter",
        "up" | "arrowup" => "ArrowUp",
        "down" | "arrowdown" => "ArrowDown",
        "left" | "arrowleft" => "ArrowLeft",
        "right" | "arrowright" => "ArrowRight",
        "home" => "Home",
        "end" => "End",
        "pageup" | "pgup" => "PageUp",
        "pagedown" | "pgdown" => "PageDown",
        "escape" | "esc" => "Escape",
        "capslock" => "CapsLock",
        "numlock" => "NumLock",
        "scrolllock" => "ScrollLock",
        "printscreen" => "PrintScreen",
        "pause" => "Pause",
        "contextmenu" => "ContextMenu",
        "help" => "Help",
        "intlbackslash" => "IntlBackslash",
        "volumeup" | "audiovolumeup" => "AudioVolumeUp",
        "volumedown" | "audiovolumedown" => "AudioVolumeDown",
        "volumemute" | "audiovolumemute" => "AudioVolumeMute",
        "medianexttrack" | "mediatracknext" => "MediaTrackNext",
        "mediaprevioustrack" | "mediatrackprevious" => "MediaTrackPrevious",
        "mediastop" => "MediaStop",
        "mediaplaypause" => "MediaPlayPause",
        "browserback" => "BrowserBack",
        "browserforward" => "BrowserForward",
        "browserrefresh" => "BrowserRefresh",
        "browserstop" => "BrowserStop",
        "browsersearch" => "BrowserSearch",
        "browserfavorites" => "BrowserFavorites",
        "browserhome" => "BrowserHome",
        "numadd" => "NumpadAdd",
        "numsub" => "NumpadSubtract",
        "nummult" => "NumpadMultiply",
        "numdiv" => "NumpadDivide",
        "numdec" => "NumpadDecimal",
        "equal" => "Equal",
        "minus" => "Minus",
        "comma" => "Comma",
        "period" => "Period",
        "slash" => "Slash",
        "backslash" => "Backslash",
        "bracketleft" => "BracketLeft",
        "bracketright" => "BracketRight",
        "semicolon" => "Semicolon",
        "quote" => "Quote",
        "backquote" => "Backquote",
        // W3C code names, as muda accepts them: KeyA, Digit1, NumpadEnter.
        _ => return w3c_code(&lower),
    };
    Some((code.into(), false))
}

fn w3c_code(lower: &str) -> Option<(String, bool)> {
    let single = |rest: &str| (rest.len() == 1).then(|| rest.as_bytes()[0]);
    if let Some(letter) = lower.strip_prefix("key").and_then(single)
        && letter.is_ascii_lowercase()
    {
        return Some((format!("Key{}", letter.to_ascii_uppercase() as char), false));
    }
    if let Some(digit) = lower.strip_prefix("digit").and_then(single)
        && digit.is_ascii_digit()
    {
        return Some((format!("Digit{}", digit as char), false));
    }
    let rest = lower.strip_prefix("numpad")?;
    let code = match rest {
        "enter" => "NumpadEnter".into(),
        "add" => "NumpadAdd".into(),
        "subtract" => "NumpadSubtract".into(),
        "multiply" => "NumpadMultiply".into(),
        "divide" => "NumpadDivide".into(),
        "decimal" => "NumpadDecimal".into(),
        "comma" => "NumpadComma".into(),
        "equal" => "NumpadEqual".into(),
        _ => match single(rest) {
            Some(digit) if digit.is_ascii_digit() => format!("Numpad{}", digit as char),
            _ => return None,
        },
    };
    Some((code, false))
}

/// A queued click or shortcut belongs to the installed menu that produced it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct MenuSelection {
    generation: u64,
    path: Vec<usize>,
}

/// Index enabled leaves at installation so clicks and accelerators select
/// the same item even when commands in two submenus share an id.
#[derive(Default)]
pub(crate) struct MenuState {
    generation: u64,
    menu: Option<Menu>,
    commands: HashMap<String, Vec<usize>>,
    accelerators: Vec<(Accelerator, Vec<usize>)>,
}

impl MenuState {
    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn model(&self) -> Option<&Menu> {
        self.menu.as_ref()
    }

    pub(crate) fn set(&mut self, menu: Option<Menu>) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.generation = NEXT.fetch_add(1, Ordering::Relaxed);
        self.accelerators.clear();
        self.commands.clear();
        if let Some(menu) = &menu {
            self.index(&menu.items, &mut Vec::new());
        }
        self.menu = menu;
    }

    fn index(&mut self, items: &[MenuItem], path: &mut Vec<usize>) {
        for (i, item) in items.iter().enumerate() {
            path.push(i);
            let shortcut = match item {
                MenuItem::Submenu {
                    enabled: true,
                    items,
                    ..
                } => {
                    self.index(items, path);
                    None
                }
                MenuItem::Command {
                    enabled: true,
                    id,
                    accelerator,
                    ..
                } => {
                    self.commands
                        .entry(id.clone())
                        .or_insert_with(|| path.clone());
                    accelerator.as_deref()
                }
                MenuItem::Role {
                    role, accelerator, ..
                } => match role {
                    MenuRole::CloseWindow | MenuRole::Quit => {
                        accelerator.as_deref().or_else(|| default_shortcut(role))
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(text) = shortcut {
                match Accelerator::parse(text) {
                    Ok(accelerator) => self.accelerators.push((accelerator, path.clone())),
                    Err(error) => eprintln!("squark-runtime: menu accelerator ignored: {error}"),
                }
            }
            path.pop();
        }
    }

    pub(crate) fn resolve(&mut self, selection: &MenuSelection) -> Option<Activation> {
        if self.generation != selection.generation {
            return None;
        }
        let (last, parents) = selection.path.split_last()?;
        let mut items = &mut self.menu.as_mut()?.items;
        for index in parents {
            let MenuItem::Submenu {
                enabled: true,
                items: children,
                ..
            } = items.get_mut(*index)?
            else {
                return None;
            };
            items = children;
        }
        match items.get_mut(*last)? {
            MenuItem::Command {
                enabled: true,
                id,
                checked,
                ..
            } => {
                if let Some(value) = checked {
                    *value = !*value;
                }
                Some(Activation::Command(id.clone()))
            }
            MenuItem::Role { role, .. } => Some(match role {
                MenuRole::Undo => Activation::Edit(EditCommand::Undo),
                MenuRole::Redo => Activation::Edit(EditCommand::Redo),
                MenuRole::Cut => Activation::Edit(EditCommand::Cut),
                MenuRole::Copy => Activation::Edit(EditCommand::Copy),
                MenuRole::Paste => Activation::Edit(EditCommand::Paste),
                MenuRole::SelectAll => Activation::Edit(EditCommand::SelectAll),
                MenuRole::About(info) => Activation::About(info.clone()),
                MenuRole::CloseWindow => Activation::Close,
                MenuRole::Quit => Activation::Quit,
            }),
            _ => None,
        }
    }

    fn select(&self, path: &[usize]) -> MenuSelection {
        MenuSelection {
            generation: self.generation,
            path: path.to_vec(),
        }
    }

    pub(crate) fn accelerator(&self, task: &InputTask) -> Option<MenuSelection> {
        let Input::Key {
            kind: KeyKind::Down,
            code,
            composing: false,
            ..
        } = &task.input
        else {
            return None;
        };
        self.accelerators
            .iter()
            .find(|(key, _)| key.matches(task.modifiers, code))
            .map(|(_, path)| self.select(path))
    }

    pub(crate) fn command(&self, id: &str) -> Option<MenuSelection> {
        self.commands.get(id).map(|path| self.select(path))
    }

    fn leaf(&self, path: &[usize]) -> Option<&MenuItem> {
        let mut items = &self.menu.as_ref()?.items;
        let (last, parents) = path.split_last()?;
        for index in parents {
            let MenuItem::Submenu {
                enabled: true,
                items: children,
                ..
            } = items.get(*index)?
            else {
                return None;
            };
            items = children;
        }
        items.get(*last)
    }

    pub(crate) fn item(&self, path: &[usize]) -> Option<MenuSelection> {
        matches!(
            self.leaf(path)?,
            MenuItem::Command { enabled: true, .. } | MenuItem::Role { .. }
        )
        .then(|| self.select(path))
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn checked(&self, selection: &MenuSelection) -> Option<bool> {
        if selection.generation == self.generation
            && let MenuItem::Command { checked, .. } = self.leaf(&selection.path)?
        {
            return *checked;
        }
        None
    }

    /// The menu in the page API's template shape, for test control.
    pub(crate) fn to_json(&self) -> Value {
        self.menu
            .as_ref()
            .map_or(Value::Null, |menu| Value::Array(template(&menu.items)))
    }
}

fn template(items: &[MenuItem]) -> Vec<Value> {
    items
        .iter()
        .map(|item| match item {
            MenuItem::Command {
                id,
                label,
                accelerator,
                enabled,
                checked,
            } => {
                let mut value = json!({ "id": id, "label": label, "enabled": enabled });
                if let Some(accelerator) = accelerator {
                    value["accelerator"] = json!(accelerator);
                }
                if let Some(checked) = checked {
                    value["type"] = json!("checkbox");
                    value["checked"] = json!(checked);
                }
                value
            }
            MenuItem::Submenu {
                label,
                enabled,
                items,
            } => json!({ "label": label, "enabled": enabled, "submenu": template(items) }),
            MenuItem::Separator => json!({ "type": "separator" }),
            MenuItem::Role {
                role,
                label,
                accelerator,
            } => {
                let name = match role {
                    MenuRole::Undo => "undo",
                    MenuRole::Redo => "redo",
                    MenuRole::Cut => "cut",
                    MenuRole::Copy => "copy",
                    MenuRole::Paste => "paste",
                    MenuRole::SelectAll => "selectAll",
                    MenuRole::CloseWindow => "close",
                    MenuRole::Quit => "quit",
                    MenuRole::About(_) => "about",
                };
                let mut value = json!({ "role": name });
                if let Some(label) = label {
                    value["label"] = json!(label);
                }
                if let Some(accelerator) = accelerator {
                    value["accelerator"] = json!(accelerator);
                }
                value
            }
        })
        .collect()
}

fn default_shortcut(role: &MenuRole) -> Option<&'static str> {
    match role {
        MenuRole::CloseWindow => Some("CmdOrCtrl+W"),
        MenuRole::Quit if !cfg!(windows) => Some("CmdOrCtrl+Q"),
        _ => None,
    }
}

pub(crate) fn role_label(role: &MenuRole) -> &'static str {
    match role {
        MenuRole::Undo => "Undo",
        MenuRole::Redo => "Redo",
        MenuRole::Cut => "Cut",
        MenuRole::Copy => "Copy",
        MenuRole::Paste => "Paste",
        MenuRole::SelectAll => "Select All",
        MenuRole::CloseWindow => "Close Window",
        MenuRole::Quit => "Quit",
        MenuRole::About(_) => "About",
    }
}

type Decision = Receiver<Result<InputResult, DocumentError>>;

/// Waits for the page's decisions on shortcuts in the order they arrive.
pub(crate) struct KeyDecisions<A> {
    jobs: Sender<(Decision, A)>,
}

/// How long a page may take to handle a key before the accelerator is
/// dropped (a page that blocks its event loop that long has bigger issues).
const DECISION_TIMEOUT: Duration = Duration::from_secs(10);

impl<A: Send + 'static> KeyDecisions<A> {
    /// `activate` runs on the decision thread; it returns false once the
    /// window has gone.
    pub(crate) fn start(activate: impl Fn(A) -> bool + Send + 'static) -> Self {
        let (jobs, received) = mpsc::channel::<(Decision, A)>();
        let _ = thread::Builder::new()
            .name("squark-menu-keys".into())
            .spawn(move || {
                for (decision, activation) in received {
                    let allowed = matches!(
                        decision.recv_timeout(DECISION_TIMEOUT),
                        Ok(Ok(result)) if !result.default_prevented
                    );
                    if allowed && !activate(activation) {
                        break;
                    }
                }
            });
        Self { jobs }
    }

    /// The reply channel to send with the key, whose decision activates
    /// `activation` unless the page cancels the key.
    pub(crate) fn watch(&self, activation: A) -> Sender<Result<InputResult, DocumentError>> {
        let (sender, decision) = mpsc::channel();
        let _ = self.jobs.send((decision, activation));
        sender
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use squark_types::{NodeId, native::AboutInfo};

    use super::*;

    fn ctrl() -> Modifiers {
        Modifiers {
            ctrl: !cfg!(target_os = "macos"),
            meta: cfg!(target_os = "macos"),
            ..Modifiers::default()
        }
    }

    fn key(code: &str, modifiers: Modifiers) -> InputTask {
        InputTask {
            document: squark_types::DocumentId::ROOT,
            request: 1,
            target: NodeId::NONE,
            related: NodeId::NONE,
            time: Instant::now(),
            modifiers,
            input: Input::Key {
                kind: KeyKind::Down,
                key: String::new(),
                code: code.into(),
                location: 0,
                repeat: false,
                composing: false,
            },
        }
    }

    #[test]
    fn accelerators_parse_electron_and_tauri_syntax() {
        let parse = |text| Accelerator::parse(text).unwrap();
        assert_eq!(
            parse("CmdOrCtrl+Shift+F"),
            Accelerator {
                modifiers: Modifiers {
                    shift: true,
                    ..ctrl()
                },
                code: "KeyF".into()
            }
        );
        assert_eq!(parse("CmdOrCtrl+=").code, "Equal");
        assert_eq!(parse("CmdOrCtrl+,").code, "Comma");
        assert_eq!(parse("CmdOrCtrl+Return").code, "Enter");
        assert_eq!(parse("CmdOrCtrl+F5").code, "F5");
        assert_eq!(parse("Alt+num7").code, "Numpad7");
        assert_eq!(parse("ctrl+KeyP").code, "KeyP");
        assert_eq!(parse("Ctrl+Digit3").code, "Digit3");
        assert_eq!(parse("Ctrl+NumpadEnter").code, "NumpadEnter");
        let plus = parse("Ctrl+Plus");
        assert_eq!((plus.code.as_str(), plus.modifiers.shift), ("Equal", true));
        assert_eq!(parse("Ctrl+PLUS"), plus);
        assert_eq!(parse("Ctrl++"), plus);
        assert_eq!(parse("Ctrl + +"), plus);
        assert_eq!(
            parse("CmdOrCtrl++"),
            Accelerator {
                modifiers: Modifiers {
                    shift: true,
                    ..ctrl()
                },
                code: "Equal".into(),
            }
        );
        assert_eq!(
            parse("+"),
            Accelerator {
                modifiers: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                code: "Equal".into(),
            }
        );
        assert!(parse("Opt+Del").modifiers.alt);
        assert_eq!(parse("Opt+Del").code, "Delete");
        assert_eq!(parse("Ctrl+Ins").code, "Insert");
        assert_eq!(parse("Ctrl+PgUp").code, "PageUp");
        assert_eq!(parse("Ctrl+PgDown").code, "PageDown");
        assert_eq!(parse("Ctrl+Pause").code, "Pause");
        assert_eq!(parse("Ctrl+ContextMenu").code, "ContextMenu");
        assert_eq!(parse("Ctrl+IntlBackslash").code, "IntlBackslash");
        assert_eq!(parse("Ctrl+NumpadComma").code, "NumpadComma");
        assert_eq!(
            parse("Ctrl+VolumeUp").code,
            format!("{:?}", winit::keyboard::KeyCode::AudioVolumeUp)
        );
        assert_eq!(
            parse("Ctrl+VolumeDown").code,
            format!("{:?}", winit::keyboard::KeyCode::AudioVolumeDown)
        );
        assert_eq!(
            parse("Ctrl+VolumeMute").code,
            format!("{:?}", winit::keyboard::KeyCode::AudioVolumeMute)
        );
        assert_eq!(
            parse("Ctrl+MediaNextTrack").code,
            format!("{:?}", winit::keyboard::KeyCode::MediaTrackNext)
        );
        assert_eq!(
            parse("Ctrl+MediaPreviousTrack").code,
            format!("{:?}", winit::keyboard::KeyCode::MediaTrackPrevious)
        );
        assert_eq!(
            parse("Ctrl+MediaStop").code,
            format!("{:?}", winit::keyboard::KeyCode::MediaStop)
        );
        assert_eq!(
            parse("Ctrl+MediaPlayPause").code,
            format!("{:?}", winit::keyboard::KeyCode::MediaPlayPause)
        );
        assert_eq!(
            parse("Ctrl+BrowserBack").code,
            format!("{:?}", winit::keyboard::KeyCode::BrowserBack)
        );
        assert!(parse("Super+Up").modifiers.meta);
        assert!(Accelerator::parse("Hyper+A").is_err());
        assert!(Accelerator::parse("Ctrl+Banana").is_err());
        assert!(Accelerator::parse("Ctrl+").is_err());
        assert!(Accelerator::parse("++").is_err());
        assert!(Accelerator::parse("Ctrl+++").is_err());
        assert!(Accelerator::parse("Ctrl++A").is_err());
        assert!(Accelerator::parse("").is_err());
    }

    #[test]
    fn enabled_commands_and_close_roles_have_accelerators_editing_roles_do_not() {
        let mut state = MenuState::default();
        state.set(Some(Menu {
            items: vec![
                MenuItem::submenu(
                    "&File",
                    vec![
                        MenuItem::command("file.open", "Open").with_accelerator("CmdOrCtrl+O"),
                        MenuItem::Command {
                            id: "file.save".into(),
                            label: "Save".into(),
                            accelerator: Some("CmdOrCtrl+S".into()),
                            enabled: false,
                            checked: None,
                        },
                        MenuItem::role(MenuRole::Quit),
                        MenuItem::command("bad", "Bad").with_accelerator("Ctrl+Banana"),
                    ],
                ),
                MenuItem::submenu(
                    "Edit",
                    vec![
                        MenuItem::role(MenuRole::Copy),
                        MenuItem::role(MenuRole::About(AboutInfo::default())),
                    ],
                ),
            ],
        }));
        assert_eq!(
            state
                .accelerator(&key("KeyO", ctrl()))
                .and_then(|item| state.resolve(&item)),
            Some(Activation::Command("file.open".into()))
        );
        assert_eq!(state.accelerator(&key("KeyS", ctrl())), None, "disabled");
        assert_eq!(
            state.accelerator(&key("KeyC", ctrl())),
            None,
            "the page's copy"
        );
        assert_eq!(
            state.accelerator(&key("KeyO", Modifiers::default())),
            None,
            "modifiers must match exactly"
        );
        let quit = state
            .accelerator(&key("KeyQ", ctrl()))
            .and_then(|item| state.resolve(&item));
        assert_eq!(quit, (!cfg!(windows)).then_some(Activation::Quit));
        let mut up = key("KeyO", ctrl());
        if let Input::Key { kind, .. } = &mut up.input {
            *kind = KeyKind::Up;
        }
        assert_eq!(state.accelerator(&up), None);

        assert_eq!(
            state
                .command("file.open")
                .and_then(|item| state.resolve(&item)),
            Some(Activation::Command("file.open".into()))
        );
        assert_eq!(state.command("file.save"), None);
        let json = state.to_json();
        assert_eq!(json[0]["label"], "&File");
        assert_eq!(json[0]["submenu"][0]["accelerator"], "CmdOrCtrl+O");
        assert_eq!(json[0]["submenu"][2], json!({ "role": "quit" }));
        assert_eq!(json[1]["submenu"][1]["role"], "about");

        state.set(None);
        assert_eq!(state.accelerator(&key("KeyO", ctrl())), None);
        assert_eq!(state.to_json(), Value::Null);
    }

    #[test]
    fn queued_selections_only_activate_the_menu_that_created_them() {
        let menu = Menu {
            items: vec![MenuItem::command("save", "Save").with_accelerator("CmdOrCtrl+S")],
        };
        let mut editor = MenuState::default();
        let mut preview = MenuState::default();
        editor.set(Some(menu.clone()));
        preview.set(Some(menu.clone()));
        let click = editor.command("save").unwrap();
        let key = editor.accelerator(&key("KeyS", ctrl())).unwrap();
        let other = preview.command("save").unwrap();
        assert_eq!(
            editor.resolve(&click),
            Some(Activation::Command("save".into()))
        );
        assert_eq!(preview.resolve(&click), None);
        editor.set(Some(menu));
        assert_eq!(editor.resolve(&key), None);
        editor.set(None);
        assert_eq!(editor.resolve(&click), None);
        assert_eq!(
            preview.resolve(&other),
            Some(Activation::Command("save".into()))
        );
    }

    #[test]
    fn checkbox_click_and_accelerator_toggle_only_the_selected_leaf() {
        let checkbox = |shortcut: &str| MenuItem::Command {
            id: "wrap".into(),
            label: "Wrap lines".into(),
            accelerator: Some(shortcut.into()),
            enabled: true,
            checked: Some(false),
        };
        let model = Menu {
            items: vec![MenuItem::submenu(
                "View",
                vec![checkbox("F5"), checkbox("F6")],
            )],
        };
        let mut state = MenuState::default();
        state.set(Some(model.clone()));
        let click = state.item(&[0, 1]).unwrap();
        let shortcut = state.accelerator(&key("F6", Modifiers::default())).unwrap();
        assert_eq!(click, shortcut);
        assert_ne!(state.command("wrap").unwrap(), click);
        assert_eq!(
            state.resolve(&click),
            Some(Activation::Command("wrap".into()))
        );
        let items = &state.to_json()[0]["submenu"];
        assert_eq!(items[0]["checked"], false);
        assert_eq!(items[1]["checked"], true);
        state.resolve(&shortcut);
        assert_eq!(state.to_json()[0]["submenu"][1]["checked"], false);
        state.set(Some(model));
        assert_eq!(state.resolve(&click), None);
        assert_eq!(state.to_json()[0]["submenu"][1]["checked"], false);
    }

    #[test]
    fn decisions_activate_only_keys_the_page_left_alone() {
        let (seen, activated) = mpsc::channel();
        let decisions = KeyDecisions::start(move |activation| seen.send(activation).is_ok());
        let first = decisions.watch(Activation::Command("kept".into()));
        let second = decisions.watch(Activation::Command("cancelled".into()));
        let third = decisions.watch(Activation::Close);
        third
            .send(Ok(InputResult {
                request: 3,
                default_prevented: false,
            }))
            .unwrap();
        second
            .send(Ok(InputResult {
                request: 2,
                default_prevented: true,
            }))
            .unwrap();
        first
            .send(Ok(InputResult {
                request: 1,
                default_prevented: false,
            }))
            .unwrap();
        let timeout = Duration::from_secs(5);
        assert_eq!(
            activated.recv_timeout(timeout),
            Ok(Activation::Command("kept".into()))
        );
        assert_eq!(activated.recv_timeout(timeout), Ok(Activation::Close));
        drop(decisions);
        assert!(activated.recv_timeout(timeout).is_err());
    }
}
