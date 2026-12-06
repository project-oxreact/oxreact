// SPDX-License-Identifier: MIT
use super::*;

// The macOS backend matches media-key events against the canonical HotKey
// including its ID. Carbon registers ordinary combinations under this ID too.
pub(super) fn register(
    manager: &GlobalHotKeyManager,
    key: &mut HotKey,
    _: u64,
    _: &HashMap<u32, Binding>,
) -> Result<(), ShellError> {
    if let Err(error) = manager.register(*key) {
        if matches!(
            key.key,
            global_hotkey::hotkey::Code::MediaPlayPause
                | global_hotkey::hotkey::Code::MediaTrackNext
                | global_hotkey::hotkey::Code::MediaTrackPrevious
                | global_hotkey::hotkey::Code::MediaFastForward
                | global_hotkey::hotkey::Code::MediaRewind
        ) {
            // Permission to watch media keys can be denied after the wrapper inserts the key.
            let _ = manager.unregister(*key);
        }
        return Err(os_error(error));
    }
    Ok(())
}
