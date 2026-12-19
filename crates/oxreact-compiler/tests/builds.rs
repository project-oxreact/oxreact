// SPDX-License-Identifier: MIT
//! Opt-in end-to-end checks over existing web builds. Never invoke a bundler.

use std::collections::BTreeSet;
use std::path::Path;

use oxreact_compiler::analyze;
use serde_json::Value;

#[test]
#[ignore = "requires the prebuilt Vite dist directories"]
fn vite_builds() {
    for name in ["counter", "virtual-list", "shadcn", "todomvc", "workbench"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps")
            .join(name)
            .join("dist");
        let report = analyze(&path, "index.html", false).unwrap();
        let modules = report["modules"].as_array().unwrap();
        let diagnostics = report["diagnostics"].as_array().unwrap();
        println!(
            "{name}: {} bytes, {} modules, {} diagnostics, {} us, input {}",
            report["sizes"]["webBytes"],
            modules.len(),
            diagnostics.len(),
            report["timingsUs"]["total"],
            report["inputSha256"]
        );
        println!(
            "{:?}",
            diagnostics
                .iter()
                .map(|d| d["reason"].as_str().unwrap())
                .collect::<BTreeSet<_>>()
        );
        assert!(!modules.is_empty());
        assert!(
            diagnostics
                .iter()
                .all(|d| d["reason"] != "invalid JavaScript")
        );
        assert_eq!(report["precalculation"]["rewrites"], 0);
        let totals = &report["precalculation"]["totals"];
        assert_eq!(totals["sources"], modules.len());
        assert_eq!(totals["unparsed"], 0);
        println!(
            "  {} fold candidates, {} dynamic operations",
            totals["folds"], totals["dynamic"]["total"]
        );
        if name == "workbench" {
            let edges = report["edges"].as_array().unwrap();
            assert!(
                edges.iter().any(|e| e["kind"] == "worker"
                    && e["to"].as_str().unwrap().contains("editor.worker-"))
            );
            assert!(edges.iter().filter(|e| e["kind"] == "lazy").count() >= 2);
        }
    }
}

#[test]
#[ignore = "requires the unchanged vendored Excalidraw production build"]
fn excalidraw_build() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/excalidraw/excalidraw-app/build");
    let plan = analyze(&path, "index.html", false).unwrap();
    let edges = plan["edges"].as_array().unwrap();
    let lazy = edges.iter().filter(|edge| edge["kind"] == "lazy").count();
    let diagnostics = plan["diagnostics"].as_array().unwrap();
    println!(
        "Excalidraw: {} files, {} scripts, {} edges, {lazy} lazy imports, {} compatibility diagnostics, {} us, {}",
        plan["files"].as_object().unwrap().len(),
        plan["modules"].as_array().unwrap().len(),
        edges.len(),
        diagnostics.len(),
        plan["timingsUs"]["total"],
        plan["inputSha256"]
    );
    assert!(lazy > 0);
    assert!(
        diagnostics
            .iter()
            .all(|d| d["reason"] != "invalid JavaScript")
    );
    assert_eq!(plan["precalculation"]["rewrites"], 0);
    assert_eq!(plan["sizes"]["emittedBytes"], 0);
    let totals = &plan["precalculation"]["totals"];
    assert_eq!(totals["sources"], plan["modules"].as_array().unwrap().len());
    assert_eq!(totals["unparsed"], 0);
    println!(
        "  {} fold candidates, {} dynamic operations",
        totals["folds"], totals["dynamic"]["total"]
    );
    assert!(
        plan["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "workers")
    );
}

#[test]
#[ignore = "requires the built React frame-preview fixture"]
fn frame_preview() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/frame-preview/dist");
    let report = analyze(&path, "index.html", false).unwrap();
    assert!(
        report["documents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|doc| doc["id"] == "/packaged.html")
    );
    assert!(
        report["modules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|module| module["realm"] == "/packaged.html"
                && module["location"]["file"] == "/packaged.html")
    );
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diag| diag["reason"] == "unresolved dynamic frame srcdoc"
                && diag["location"]["line"].is_number()
                && diag["chain"][0] == "/index.html")
    );
    assert!(
        report["reasons"]["frames"]
            .to_string()
            .contains("frame element")
    );
    assert_eq!(report["precalculation"]["rewrites"], 0);
}

#[test]
#[ignore = "requires the M0 fixture directory"]
fn fixture_graphs_are_reproducible() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/aot/fixtures");
    for name in ["shell", "counter", "virtual-list", "shadcn", "workbench"] {
        let run = || {
            let mut plan = analyze(&dir.join(name).join("dist"), "index.html", false).unwrap();
            plan.as_object_mut().unwrap().remove("timingsUs");
            plan
        };
        let one = run();
        assert!(one == run(), "unstable normalized analysis of {name}");
        assert_eq!(one["runtime"]["verified"], false);
        assert_eq!(one["runtime"]["selected"], Value::Null);
        println!(
            "{name}: {} scripts, {} dependencies, {} required capabilities",
            one["modules"].as_array().unwrap().len(),
            one["edges"].as_array().unwrap().len(),
            one["capabilities"].as_array().unwrap().len()
        );
    }
}
