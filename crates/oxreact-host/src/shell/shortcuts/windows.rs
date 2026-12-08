// SPDX-License-Identifier: MIT
use super::*;

// Win32 reserves IDs from 0xc000 up for shared DLLs. A fresh ID also
// distinguishes queued WM_HOTKEY messages from an earlier registration.
pub(super) fn register(
    manager: &GlobalHotKeyManager,
    key: &mut HotKey,
    sequence: u64,
    bindings: &HashMap<u32, Binding>,
) -> Result<(), ShellError> {
    const LIMIT: u64 = 0xbfff;
    for offset in 0..LIMIT {
        let candidate = (1 + (sequence % LIMIT + offset) % LIMIT) as u32;
        if bindings.values().all(|b| b.key.id() != candidate) {
            key.id = candidate;
            return manager.register(*key).map_err(os_error);
        }
    }
    Err(ShellError::Failed("no available Win32 hotkey ID".into()))
}
