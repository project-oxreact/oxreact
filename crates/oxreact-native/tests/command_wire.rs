// SPDX-License-Identifier: MIT
#![cfg(feature = "modules")]

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[oxreact_native::wire_type]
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

#[oxreact_native::wire_type]
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
enum Choice {
    Page(u32, String),
    Empty,
}

#[oxreact_native::wire_type]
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
    assert_eq!(
        json!(Failure::Failed {
            reason: "missing".into()
        }),
        wire["error"]
    );
    assert_eq!(json!(("paper", 9_007_199_254_740_991_u64)), wire["event"]);
    assert_eq!(json!(()), wire["unit"]);
}

#[cfg(feature = "type-export")]
mod typed {
    use super::*;
    use oxreact_native::{App, Event, Module, State, export, handlers, types::describe};

    const CHANGED: Event<(String, u64)> = Event::new("document:changed");

    #[export(rename = "save")]
    fn put(
        _app: App,
        _state: State<bool>,
        new_document: Document,
        revision: Option<u64>,
    ) -> Result<Document, Failure> {
        let _ = revision;
        Ok(new_document)
    }

    #[export(rename_all = "snake_case")]
    fn echo(raw_value: Value) -> Value {
        raw_value
    }

    #[test]
    fn describes_enabled_commands_and_events_without_running_setup() {
        let modules = vec![
            Module::new("documents")
                .commands(handlers![put, echo])
                .event(CHANGED)
                .setup(|_| panic!("description ran setup")),
            Module::new("also-enabled").event(CHANGED),
            Module::new("hidden").event(Event::<bool>::new(CHANGED.name())),
        ];
        let metadata = describe(modules, &["documents".into(), "also-enabled".into()]).unwrap();
        let save = &metadata.modules["documents"]["save"];
        assert_eq!(save.arguments.len(), 2);
        assert!(save.arguments["revision"].optional);
        assert!(!save.arguments["newDocument"].optional);
        assert_eq!(save.arguments["revision"].ty, "number | null");
        assert!(
            save.arguments["newDocument"]
                .ty
                .ends_with("Document_Deserialize"),
            "{save:?}"
        );
        assert!(save.result.ends_with("Document_Serialize"), "{save:?}");
        assert!(save.error.as_ref().unwrap().ends_with("Failure"));
        assert_eq!(metadata.events["document:changed"], "[string, number]");
        assert!(!metadata.modules.contains_key("hidden"));
        assert_eq!(metadata.modules["documents"]["echo"].arguments.len(), 1);
        assert!(
            metadata.modules["documents"]["echo"]
                .arguments
                .contains_key("raw_value")
        );
        for wire_fact in [
            "newName: string",
            "oldName: string",
            "count?: number",
            "count: number",
            "note?",
            "failed",
            "reason: string",
            "page",
            "empty",
        ] {
            assert!(
                metadata.definitions.contains(wire_fact),
                "missing {wire_fact}: {}",
                metadata.definitions
            );
        }
    }

    #[test]
    fn incompatible_event_payloads_report_both_registrations() {
        let modules = vec![
            Module::new("a").event(CHANGED),
            Module::new("b").event(Event::<bool>::new(CHANGED.name())),
        ];
        let err = describe(modules, &["a".into(), "b".into()]).unwrap_err();
        assert!(
            err.contains("document:changed") && err.contains("in a and b"),
            "{err}"
        );
    }
}

#[cfg(feature = "type-export")]
mod same_names {
    use oxreact_native::{Event, Module, types::describe};
    mod first {
        #[oxreact_native::wire_type]
        #[derive(serde::Serialize)]
        pub struct Item {
            #[serde(rename(serialize = "firstOut", deserialize = "firstIn"))]
            pub value: String,
        }
    }
    mod second {
        #[oxreact_native::wire_type]
        #[derive(serde::Serialize)]
        pub struct Item {
            #[serde(rename(serialize = "secondOut", deserialize = "secondIn"))]
            pub value: bool,
        }
    }
    #[test]
    fn same_named_directional_types_keep_their_own_fields() {
        let module = Module::new("both")
            .event(Event::<first::Item>::new("one"))
            .event(Event::<second::Item>::new("two"));
        let out = describe(vec![module], &["both".into()]).unwrap();
        assert_ne!(out.events["one"], out.events["two"]);
        for field in [
            "firstOut: string",
            "firstIn: string",
            "secondOut: boolean",
            "secondIn: boolean",
        ] {
            assert!(
                out.definitions.contains(field),
                "missing {field}: {}",
                out.definitions
            );
        }
    }
}

mod codec {
    pub(super) fn encode<S: serde::Serializer>(
        value: &u32,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }
}

#[oxreact_native::wire_type]
#[derive(Serialize)]
struct Custom {
    #[serde(serialize_with = "codec::encode")]
    #[wire(as_type = String)]
    id: u32,
}

#[test]
fn explicit_wire_type_agrees_with_a_custom_serializer() {
    assert_eq!(json!(Custom { id: 42 }), json!({"id": "42"}));
    #[cfg(feature = "type-export")]
    {
        let module = oxreact_native::Module::new("demo")
            .event(oxreact_native::Event::<Custom>::new("custom"));
        let description = oxreact_native::types::describe(vec![module], &["demo".into()]).unwrap();
        assert!(
            description.definitions.contains("id: string"),
            "{}",
            description.definitions
        );
    }
}

#[cfg(feature = "type-export")]
#[test]
fn handwritten_commands_require_a_description_only_when_enabled() {
    struct Raw;
    impl oxreact_native::Command for Raw {
        fn name(&self) -> &'static str {
            "handwritten"
        }
        fn invoke(&self, _: oxreact_native::App, _: String) -> oxreact_native::Invocation {
            unreachable!()
        }
    }
    let module = || oxreact_native::Module::new("manual").commands(vec![Box::new(Raw)]);
    assert!(
        oxreact_native::types::describe(vec![module()], &[])
            .unwrap()
            .modules
            .is_empty()
    );
    let error = oxreact_native::types::describe(vec![module()], &["manual".into()]).unwrap_err();
    assert!(
        error.contains("manual.handwritten") && error.contains("Command::describe"),
        "{error}"
    );
}

#[cfg(feature = "type-export")]
#[test]
fn colliding_explicit_phase_names_report_both_module_paths() {
    mod left {
        #[oxreact_native::wire_type]
        #[derive(serde::Serialize)]
        #[serde(rename = "Document")]
        pub struct First {
            #[serde(default)]
            pub x: String,
        }
    }
    mod right {
        #[oxreact_native::wire_type]
        #[derive(serde::Serialize)]
        #[serde(rename = "Document")]
        pub struct Second {
            #[serde(default)]
            pub y: bool,
        }
    }
    let modules = vec![
        oxreact_native::Module::new("writer")
            .event(oxreact_native::Event::<left::First>::new("first")),
        oxreact_native::Module::new("reader")
            .event(oxreact_native::Event::<right::Second>::new("second")),
    ];
    let error =
        oxreact_native::types::describe(modules, &["writer".into(), "reader".into()]).unwrap_err();
    for part in [
        "Document_",
        "::left::First",
        "::right::Second",
        "writer",
        "reader",
        "#[serde(rename",
        "share one Rust type",
    ] {
        assert!(error.contains(part), "{error}");
    }
}
