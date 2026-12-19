// SPDX-License-Identifier: MIT
//! Runtime-only evidence. Keep the bytecode descriptor independent of the
//! host profile so the same module bytes work in all compatible templates.

// The CLI and the matrix read this exact NUL-terminated record without
// executing the image. Bump the version for any layout or meaning change.
// The receiver is compiled only when both features are active (bridge.rs).
const fn marker() -> [u8; b"OXREACT_COMPACT_CAPS_V1:000\0".len()] {
    let mut bytes = *b"OXREACT_COMPACT_CAPS_V1:000\0";
    let start = b"OXREACT_COMPACT_CAPS_V1:".len();
    bytes[start] += cfg!(feature = "developer-tools") as u8;
    bytes[start + 1] += cfg!(all(feature = "uiir", feature = "developer-tools")) as u8;
    bytes[start + 2] += cfg!(feature = "app-runtime") as u8;
    bytes
}

#[used]
pub(super) static CAPABILITIES: [u8; marker().len()] = marker();

#[cfg(feature = "developer-tools")]
pub(super) fn report() -> serde_json::Value {
    let mut descriptor = oxreact_compact::bytecode::descriptor();
    let start = b"OXREACT_COMPACT_CAPS_V1:".len();
    descriptor["capabilities"] = serde_json::json!({
        "schema": 1,
        "developerTools": CAPABILITIES[start] == b'1',
        "uiirReceiver": CAPABILITIES[start + 1] == b'1',
        "appRuntime": CAPABILITIES[start + 2] == b'1',
    });
    descriptor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_matches_the_linked_host() {
        let expected = format!(
            "OXREACT_COMPACT_CAPS_V1:{}{}{}\0",
            u8::from(cfg!(feature = "developer-tools")),
            u8::from(cfg!(all(feature = "developer-tools", feature = "uiir"))),
            u8::from(cfg!(feature = "app-runtime"))
        );
        assert_eq!(CAPABILITIES, expected.as_bytes());
    }

    #[cfg(feature = "developer-tools")]
    #[test]
    fn runtime_extensions_do_not_change_the_bytecode_abi() {
        let mut descriptor = report();
        let capabilities = descriptor
            .as_object_mut()
            .unwrap()
            .remove("capabilities")
            .unwrap();
        assert_eq!(
            capabilities,
            serde_json::json!({
                "schema":1,"developerTools":true,"uiirReceiver":cfg!(feature="uiir"),
                "appRuntime":cfg!(feature="app-runtime")
            })
        );
        assert_eq!(descriptor, oxreact_compact::bytecode::descriptor());
    }
}
