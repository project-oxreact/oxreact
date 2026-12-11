// SPDX-License-Identifier: MIT
//! Native modules for Oxreact apps (architecture §13).
//!
//! A native module is a set of Rust commands that the app's JavaScript calls
//! by name, and events it pushes to JavaScript listeners. It is linked into
//! an app runtime, so it costs no extra process or IPC.
//!
//! ```ignore
//! use oxreact_native::{App, Module, State, export, handlers};
//!
//! #[export]
//! fn greet(name: String) -> String {
//!     format!("Hello, {name}!")
//! }
//!
//! #[export]
//! async fn watch(app: App, path: String) -> Result<(), String> {
//!     app.emit("watching", &path).map_err(|error| error.to_string())
//! }
//!
//! pub fn module() -> Module {
//!     Module::new("demo").commands(handlers![greet, watch])
//! }
//! ```
//!
//! JavaScript reaches it through the runtime's native API
//! (`invoke("demo", "greet", { name: "Ada" })`). A module runs only when the
//! app's `oxreact.config.ts` lists it under `native.modules`.
//!
//! Commands receive their arguments as one JSON object whose keys are the
//! parameter names in camelCase (`rename_all = "snake_case"` keeps them). A plain return value is the result; a
//! `Result` rejects the JavaScript promise with its error, serialized. Sync
//! commands run on a blocking thread and async commands on the runtime the
//! app's networking uses, so a module adds no threads of its own.

/// The document and host interfaces used to dispatch native module calls.
pub mod bridge;
#[cfg(feature = "crash-reports")]
pub mod crash;
#[cfg(feature = "crash-reports")]
pub use crash::{CrashReport, CrashReports};

pub use bridge::{
    AboutInfo, Activation, ActivationSource, AppWindowId, CloseRequest, DialogRequest, Menu,
    MenuItem, MenuRole, NotificationEvent, NotificationEventKind, NotificationOptions,
    NotificationPermission, OpenTarget, ScriptErrorKind, ScriptErrorRealm, ScriptErrorReport,
    ShellError, ShortcutEvent, ShortcutRegistration, ShortcutState, TrayEvent, TrayEventKind,
    TrayGeometry, TrayOptions, TrayUpdate, UpdateInfo, UpdateProgress, UpdaterCheckOptions,
    UpdaterError, WindowOp, WindowOptions,
};

#[cfg(feature = "io-runtime")]
mod io;
#[cfg(feature = "io-runtime")]
#[doc(hidden)]
pub use io::shared_runtime;

#[cfg(feature = "modules")]
mod module;
#[cfg(feature = "modules")]
pub use module::*;
#[cfg(feature = "modules")]
pub use oxreact_native_macros::{export, handlers};

#[cfg(feature = "modules")]
pub use oxreact_native_macros::wire_type;

#[cfg(feature = "type-export")]
#[doc(hidden)]
pub use specta as __reflection;
#[cfg(feature = "type-export")]
pub use specta::Type;

// Select at the API dependency, where Cargo unifies the helper's feature.
// A module author does not need a corresponding feature in their crate.
#[cfg(feature = "type-export")]
#[doc(hidden)]
#[macro_export]
macro_rules! __with_types {
    (($($typed:tt)*) ($($ordinary:tt)*)) => { $($typed)* };
}
#[cfg(all(feature = "modules", not(feature = "type-export")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __with_types {
    (($($typed:tt)*) ($($ordinary:tt)*)) => { $($ordinary)* };
}
