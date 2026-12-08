// SPDX-License-Identifier: MIT
use crate::menu::Accelerator;
use oxreact_types::host::Modifiers;

pub(super) struct Chord {
    pub trigger: String,
    pub symbol: u32,
    pub modifiers: Modifiers,
}

impl Chord {
    pub fn parse(input: &str) -> Result<Self, String> {
        let accelerator = Accelerator::parse(input)?;
        let modifiers = accelerator.modifiers;
        let (name, symbol) = keysym(&accelerator.code)
            .ok_or_else(|| format!("unsupported global shortcut {input:?}"))?;
        let mut parts: Vec<&str> = [
            (modifiers.ctrl, "CTRL"),
            (modifiers.alt, "ALT"),
            (modifiers.shift, "SHIFT"),
            (modifiers.meta, "LOGO"),
        ]
        .into_iter()
        .filter_map(|(held, name)| held.then_some(name))
        .collect();
        parts.push(&name);
        Ok(Self {
            trigger: parts.join("+"),
            symbol,
            modifiers,
        })
    }
}

// Both the portal's preferred trigger and X11's keyboard mapping use XKB keysyms.
fn keysym(code: &str) -> Option<(String, u32)> {
    if let Some(letter) = code
        .strip_prefix("Key")
        .or_else(|| code.strip_prefix("Digit"))
    {
        let name = letter.to_ascii_lowercase();
        let symbol = *name.as_bytes().first()? as u32;
        return Some((name, symbol));
    }
    if let Some(n) = code.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return Some((code.into(), 0xffbd + n));
    }
    if let Some(n) = code
        .strip_prefix("Numpad")
        .and_then(|n| n.parse::<u32>().ok())
    {
        return Some((format!("KP_{n}"), 0xffb0 + n));
    }
    let (name, symbol) = match code {
        "Space" => ("space", 0x0020),
        "Tab" => ("Tab", 0xff09),
        "Backspace" => ("BackSpace", 0xff08),
        "Delete" => ("Delete", 0xffff),
        "Insert" => ("Insert", 0xff63),
        "Enter" => ("Return", 0xff0d),
        "ArrowUp" => ("Up", 0xff52),
        "ArrowDown" => ("Down", 0xff54),
        "ArrowLeft" => ("Left", 0xff51),
        "ArrowRight" => ("Right", 0xff53),
        "Home" => ("Home", 0xff50),
        "End" => ("End", 0xff57),
        "PageUp" => ("Page_Up", 0xff55),
        "PageDown" => ("Page_Down", 0xff56),
        "Escape" => ("Escape", 0xff1b),
        "CapsLock" => ("Caps_Lock", 0xffe5),
        "NumLock" => ("Num_Lock", 0xff7f),
        "ScrollLock" => ("Scroll_Lock", 0xff14),
        "PrintScreen" => ("Print", 0xff61),
        "Pause" => ("Pause", 0xff13),
        "ContextMenu" => ("Menu", 0xff67),
        "Help" => ("Help", 0xff6a),
        "IntlBackslash" => ("less", 0x003c),
        "Equal" => ("equal", 0x003d),
        "Minus" => ("minus", 0x002d),
        "Comma" => ("comma", 0x002c),
        "Period" => ("period", 0x002e),
        "Slash" => ("slash", 0x002f),
        "Backslash" => ("backslash", 0x005c),
        "BracketLeft" => ("bracketleft", 0x005b),
        "BracketRight" => ("bracketright", 0x005d),
        "Semicolon" => ("semicolon", 0x003b),
        "Quote" => ("apostrophe", 0x0027),
        "Backquote" => ("grave", 0x0060),
        "NumpadEnter" => ("KP_Enter", 0xff8d),
        "NumpadAdd" => ("KP_Add", 0xffab),
        "NumpadSubtract" => ("KP_Subtract", 0xffad),
        "NumpadMultiply" => ("KP_Multiply", 0xffaa),
        "NumpadDivide" => ("KP_Divide", 0xffaf),
        "NumpadDecimal" => ("KP_Decimal", 0xffae),
        "NumpadComma" => ("KP_Separator", 0xffac),
        "NumpadEqual" => ("KP_Equal", 0xffbd),
        "AudioVolumeUp" => ("XF86AudioRaiseVolume", 0x1008ff13),
        "AudioVolumeDown" => ("XF86AudioLowerVolume", 0x1008ff11),
        "AudioVolumeMute" => ("XF86AudioMute", 0x1008ff12),
        "MediaTrackNext" => ("XF86AudioNext", 0x1008ff17),
        "MediaTrackPrevious" => ("XF86AudioPrev", 0x1008ff16),
        "MediaStop" => ("XF86AudioStop", 0x1008ff15),
        "MediaPlayPause" => ("XF86AudioPlay", 0x1008ff14),
        "BrowserBack" => ("XF86Back", 0x1008ff26),
        "BrowserForward" => ("XF86Forward", 0x1008ff27),
        "BrowserRefresh" => ("XF86Refresh", 0x1008ff29),
        "BrowserStop" => ("XF86Stop", 0x1008ff28),
        "BrowserSearch" => ("XF86Search", 0x1008ff1b),
        "BrowserFavorites" => ("XF86Favorites", 0x1008ff30),
        "BrowserHome" => ("XF86HomePage", 0x1008ff18),
        _ => return None,
    };
    Some((name.into(), symbol))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aliases_share_one_registration_and_portal_trigger() {
        for (input, expected) in [
            ("CmdOrCtrl+Plus", "CTRL+SHIFT+equal"),
            ("Ctrl+Shift+=", "CTRL+SHIFT+equal"),
            ("Super+Alt+F12", "ALT+LOGO+F12"),
            ("MediaPlayPause", "XF86AudioPlay"),
            ("NumAdd", "KP_Add"),
        ] {
            assert_eq!(Chord::parse(input).unwrap().trigger, expected);
        }
        assert!(Chord::parse("Ctrl+Bogus").is_err());
    }
}
