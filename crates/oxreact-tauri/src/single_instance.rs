// SPDX-License-Identifier: MIT
//! Register a secondary-launch handler on an enabled native module.
//! The pack's `shell.singleInstance` setting elects the primary at startup.

use crate::AppHandle;
pub use oxreact_native::Activation;
use oxreact_native::Module;

/// Deliver the sender's original operands and working directory with a Tauri
/// app handle. The operands start after `--` and preserve native path bytes.
pub fn on_second_launch(
    module: Module,
    callback: impl Fn(&AppHandle, &Activation) + Send + Sync + 'static,
) -> Module {
    module.on_second_launch(move |app, launch| {
        callback(&AppHandle::from_native(app.clone()), launch);
    })
}
