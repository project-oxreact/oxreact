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
