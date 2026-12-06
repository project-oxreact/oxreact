# squark-native

Write Rust commands for JavaScript apps running on Strange Quark. Mark a sync or async function with `#[export]` and register it on a named module.

```rust
use squark_native::{export, handlers, Module};

#[export]
fn greet(name: String) -> String {
    format!("Hello, {name}!")
}

pub fn modules() -> Vec<Module> {
    vec![Module::new("greetings").commands(handlers![greet])]
}
```

List the module under `native.modules` in the app configuration. A call to `invoke("greetings", "greet", { name: "Ada" })` then resolves to `"Hello, Ada!"`.

See the [native modules guide](https://github.com/project-strange-quark/strange-quark/blob/main/docs/native-modules.md) for build instructions, events, and window operations.

Use `#[squark_native::wire_type]` on a Serde payload to include its wire shape in generated bindings. The attribute applies the reflection derive when the generation helper enables `type-export`. Module crates only need their usual Serde derives and dependencies.

```rust
use serde::Serialize;
use squark_native::{App, Event, Module, export, handlers, wire_type};

#[wire_type]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    completed_steps: u32,
}

const PROGRESS: Event<Progress> = Event::new("scan:progress");

#[export]
fn update(app: App, completed_steps: u32) -> Result<(), String> {
    app.emit_typed(PROGRESS, &Progress { completed_steps })
        .map_err(|error| error.to_string())
}

pub fn scan_module() -> Module {
    Module::new("scan").event(PROGRESS).commands(handlers![update])
}
```

Use `app.window().emit_typed` to reach listeners in one window. A field with a custom Serde codec can supply its wire shape with `#[wire(as_type = String)]`, for example when a numeric ID travels as a string.
