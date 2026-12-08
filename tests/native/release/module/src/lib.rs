// SPDX-License-Identifier: MIT
use oxreact_native::{App, Event, Module, export, handlers};

const CHANGED: Event<String> = Event::new("sample:changed");

#[export]
fn greet(app: App, name: String) -> Result<String, String> {
    if name.is_empty() {
        return Err("name required".into());
    }
    let message = format!("hello {name}");
    app.emit_typed(CHANGED, &message)
        .map_err(|e| e.to_string())?;
    Ok(message)
}

pub fn modules() -> Vec<Module> {
    vec![
        Module::new("sample")
            .commands(handlers![greet])
            .event(CHANGED),
    ]
}
