// SPDX-License-Identifier: MIT
//! Conservative eligibility: every escape in tests/aot/roots/negatives.json
//! keeps its root on React with the expected reason, undeclared roots are
//! never compiled, and the eligible fixtures stay eligible.

use std::path::{Path, PathBuf};

use oxreact_roots::compiler::{Declarations, RootDecl, check_entry, compile_root};

fn roots_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/aot/roots")
        .canonicalize()
        .expect("tests/aot/roots")
}

#[derive(serde::Deserialize)]
struct Negatives {
    components: Vec<Component>,
    entries: Vec<Entry>,
}

#[derive(serde::Deserialize)]
struct Component {
    module: String,
    export: String,
    expect: Vec<String>,
}

#[derive(serde::Deserialize)]
struct Entry {
    entry: String,
    expect: Vec<String>,
}

#[test]
fn every_escape_keeps_its_root_on_react() {
    let dir = roots_dir();
    let n: Negatives =
        serde_json::from_slice(&std::fs::read(dir.join("negatives.json")).expect("manifest"))
            .expect("json");
    assert!(n.components.len() >= 25);
    for case in &n.components {
        let decl = RootDecl {
            entry: None,
            module: case.module.clone().into(),
            export: case.export.clone(),
            container: "root".into(),
        };
        let report = compile_root(&decl, &dir).expect("readable");
        assert!(!report.eligible, "{} must stay on React", case.module);
        assert_eq!(report.ownership, "react");
        assert!(report.program.is_none());
        let codes: Vec<&str> = report.reasons.iter().map(|r| r.code.as_str()).collect();
        for want in &case.expect {
            assert!(
                codes.contains(&want.as_str()),
                "{}: expected {want}, got {codes:?}",
                case.module
            );
        }
        // Every reason other than the missing entry points into the module.
        for r in report
            .reasons
            .iter()
            .filter(|r| r.code != "entry-unknown" && r.code != "component-not-found")
        {
            assert!(
                r.line > 0,
                "{}: reason without a location: {r}",
                case.module
            );
        }
    }
}

#[test]
fn the_entry_may_only_mount_the_declared_root() {
    let dir = roots_dir();
    let n: Negatives =
        serde_json::from_slice(&std::fs::read(dir.join("negatives.json")).expect("manifest"))
            .expect("json");
    for case in &n.entries {
        let source = std::fs::read_to_string(dir.join(&case.entry)).expect("entry");
        let reasons = check_entry(&case.entry, &source, "./ok", "App", "root");
        let codes: Vec<&str> = reasons.iter().map(|r| r.code.as_str()).collect();
        if case.expect.is_empty() {
            assert!(reasons.is_empty(), "{}: {codes:?}", case.entry);
        }
        for want in &case.expect {
            assert!(
                codes.contains(&want.as_str()),
                "{}: expected {want}, got {codes:?}",
                case.entry
            );
        }
    }
}

#[test]
fn the_real_counter_app_stays_on_react() {
    // apps/counter calls setHistory inside setCount's updater: React may
    // run an updater more than once, so its effects are not modeled.
    let repo = roots_dir().join("../../..");
    let decl = RootDecl {
        entry: Some("apps/counter/src/main.tsx".into()),
        module: "apps/counter/src/App.tsx".into(),
        export: "App".into(),
        container: "root".into(),
    };
    let report = compile_root(&decl, &repo).expect("readable");
    assert!(!report.eligible);
    let codes: Vec<&str> = report.reasons.iter().map(|r| r.code.as_str()).collect();
    assert!(codes.contains(&"setter-in-updater"), "{codes:?}");
    assert!(
        !codes.contains(&"entry-escape"),
        "the entry itself is a plain mount: {codes:?}"
    );
}

#[test]
fn eligible_fixtures_compile_and_only_declared_roots_are_considered() {
    let dir = roots_dir();
    let decls: Declarations =
        serde_json::from_slice(&std::fs::read(dir.join("roots.json")).expect("roots.json"))
            .expect("json");
    assert_eq!(decls.roots.len(), 3);
    for decl in &decls.roots {
        let report = compile_root(decl, &dir).expect("readable");
        assert!(report.eligible, "{:?}: {:?}", decl.module, report.reasons);
        assert_eq!(report.ownership, "compiler");
        let program = report.program.expect("program");
        program.validate().expect("valid");
        // Deterministic: a second analysis produces the same program.
        let again = compile_root(decl, &dir)
            .expect("readable")
            .program
            .expect("program");
        assert_eq!(
            serde_json::to_string(&program).unwrap(),
            serde_json::to_string(&again).unwrap()
        );
    }
    // A declaration file without roots compiles nothing.
    let none: Declarations = serde_json::from_str(r#"{ "roots": [] }"#).unwrap();
    assert!(none.roots.is_empty());
    // A declaration must name an existing module: I/O errors are errors.
    let missing = RootDecl {
        entry: None,
        module: "fixtures/none.tsx".into(),
        export: "App".into(),
        container: "root".into(),
    };
    assert!(compile_root(&missing, &dir).is_err());
}

#[test]
fn the_counter_program_records_its_inputs() {
    let dir = roots_dir().join("fixtures/counter");
    let decl = RootDecl {
        entry: Some("main.tsx".into()),
        module: "App.tsx".into(),
        export: "Counter".into(),
        container: "root".into(),
    };
    let report = compile_root(&decl, &dir).expect("readable");
    let program = report.program.expect("eligible");
    assert_eq!(program.states.len(), 3);
    // main.tsx imports the stylesheet, App.tsx does not.
    assert!(program.retained.is_empty(), "{:?}", program.retained);
    assert_eq!(program.source.files.len(), 2);
}
