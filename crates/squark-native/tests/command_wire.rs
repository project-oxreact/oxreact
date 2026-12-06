// SPDX-License-Identifier: MIT
#![cfg(feature = "modules")]

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    #[serde(rename(serialize = "newName", deserialize = "oldName"))]
    name: String,
    choice: Choice,
    #[serde(default)]
    count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
enum Choice {
    Page(u32, String),
    Empty,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Failure {
    Failed { reason: String },
}

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/command-wire.json")).unwrap()
}

#[test]
fn command_wire_examples_match_serde() {
    let wire = fixture();
    let document: Document = serde_json::from_value(wire["input"].clone()).unwrap();
    assert_eq!(json!(document), wire["output"]);
    assert_eq!(json!(Failure::Failed { reason: "missing".into() }), wire["error"]);
    assert_eq!(json!(("paper", 9_007_199_254_740_991_u64)), wire["event"]);
    assert_eq!(json!(()), wire["unit"]);
}
