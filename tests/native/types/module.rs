// SPDX-License-Identifier: MIT
use serde::{Deserialize, Serialize};
use oxreact_native::{App, Event, Module, State, export, handlers, wire_type};

#[wire_type]
#[derive(Serialize, Deserialize)]
struct Page {
    #[serde(rename(serialize = "title", deserialize = "inputTitle"))]
    name: String,
    #[serde(default)]
    revision: u64,
}

#[wire_type]
#[derive(Serialize)]
#[serde(rename = "Page")]
struct ImportedPage {
    #[serde(default)]
    text: String,
}

#[wire_type]
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Failure {
    Missing { id: String },
}

#[export(rename = "save.page")]
fn save(
    _app: App,
    _state: State<bool>,
    new_page: Page,
    label: Option<String>,
) -> Result<Page, Failure> {
    let _ = (new_page, label);
    Err(Failure::Missing { id: String::new() })
}

#[export]
fn ping() {
    panic!("type generation invoked ping")
}

#[export]
fn preview(page_id: Option<u64>) -> Option<u64> {
    page_id
}

#[export]
fn echo(value: serde_json::Value) -> serde_json::Value {
    value
}

pub fn modules() -> Vec<Module> {
    let docs = Module::new("docs")
        .commands(handlers![ping, preview, echo])
        .event(Event::<Page>::new("page:\"changed\""))
        .setup(|_| panic!("type generation ran setup"));
    #[cfg(feature = "editing")]
    let docs = docs.commands(handlers![save]);
    #[cfg(feature = "extra")]
    let docs = docs.event(Event::<bool>::new("unwanted-default-event"));
    let hidden = Module::new("hidden")
        .commands(handlers![ping])
        .event(Event::<ImportedPage>::new("imported"));
    vec![docs, hidden]
}
