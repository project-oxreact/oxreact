// SPDX-License-Identifier: MIT
//! Final build graph regressions, exercised through the public API.

use std::fs;

use oxreact_compiler::{PlanInputs, analyze, analyze_with_inputs};
use serde_json::{Value, json};
use tempfile::TempDir;

fn web(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, body) in files {
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, body).unwrap();
    }
    dir
}

fn has_edge(plan: &Value, from: &str, to: &str, kind: &str) -> bool {
    plan["edges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|edge| edge["from"] == from && edge["to"] == to && edge["kind"] == kind)
}

#[test]
fn follows_conditional_urls_and_package_relative_workers() {
    let dir = web(&[
        (
            "index.html",
            "<base href=/app/><script type=module src=js/main.js></script>",
        ),
        (
            "app/js/main.js",
            r#"
            const lang = navigator.language === 'fr' ? 'fr' : 'en';
            const W = Worker;
            import(`./i18n/${lang}.js`);
            import("./routes/" + (admin ? "admin" : "guest") + ".mjs");
            new W("background.js");
            new Worker(new URL("./workers/" + (fast ? "fast" : "slow") + ".js", import.meta.url));
            navigator.serviceWorker.register("service.js");
            new SharedWorker("shared.js");
        "#,
        ),
        ("app/js/i18n/en.js", ""),
        ("app/js/i18n/fr.js", ""),
        ("app/js/routes/admin.mjs", ""),
        ("app/js/routes/guest.mjs", ""),
        ("app/background.js", "importScripts('parts/shared.js');"),
        ("app/parts/shared.js", "importScripts('util.js');"),
        ("app/util.js", "postMessage(1)"),
        ("app/js/workers/fast.js", "import '../main-lib.js'"),
        ("app/js/workers/slow.js", ""),
        ("app/js/main-lib.js", ""),
        ("app/service.js", ""),
        ("app/shared.js", ""),
    ]);
    let report = analyze(dir.path(), "index.html", true).unwrap();
    for url in [
        "/app/js/i18n/en.js",
        "/app/js/i18n/fr.js",
        "/app/js/routes/admin.mjs",
        "/app/js/routes/guest.mjs",
    ] {
        assert!(has_edge(&report, "/app/js/main.js", url, "lazy"), "{url}");
    }
    assert!(has_edge(
        &report,
        "/app/parts/shared.js",
        "/app/util.js",
        "importScripts"
    ));
    assert!(has_edge(
        &report,
        "/app/js/workers/fast.js",
        "/app/js/main-lib.js",
        "import"
    ));
    assert_eq!(report["unlinkedChunks"]["files"], json!([]));
    for cap in [
        "workers",
        "shared-workers",
        "service-workers",
        "messaging",
        "timers",
        "loader",
    ] {
        assert!(report["reasons"][cap].is_array(), "{cap}");
    }
}

#[test]
fn bounded_expansion_never_calls_application_code_or_freezes_one_branch() {
    let dir = web(&[
        ("index.html", "<script type=module src=/main.js></script>"),
        ("static.js", ""),
    ]);
    let source = dir.path().join("main.js");
    for expr in [
        "prefix + 'route.js'".to_string(),
        "`./${globalThis[key]()}.js`".to_string(),
        "({get name(){throw 1}}).name".to_string(),
        format!("`./{}.js`", "${flag?'x':'y'}".repeat(12)),
    ] {
        fs::write(&source, format!("import(known ? './static.js' : ({expr}))")).unwrap();
        let report = analyze(dir.path(), "index.html", false).unwrap();
        assert!(has_edge(&report, "/main.js", "/static.js", "lazy"));
        assert_eq!(
            report["diagnostics"][0]["reason"],
            "unresolved dynamic import"
        );
        assert!(
            report["reasons"]["web-platform"]
                .to_string()
                .contains("unresolved executable")
        );
        assert!(
            analyze(dir.path(), "index.html", true)
                .unwrap_err()
                .contains("/index.html -> /main.js")
        );
    }
}

#[test]
fn prelude_precedes_html_and_binds_native_names_flags_and_script_digests() {
    let dir = web(&[
        ("index.html", "<script type=module src=/main.js></script>"),
        ("main.js", "Symbol.for('oxreact.native');"),
        ("__oxreact/helper.js", "export const value = 1;"),
    ]);
    let names = ["editor".to_string(), "files".to_string()];
    let script = b"globalThis.key='private-content'; import('./helper.js')";
    let inputs = PlanInputs {
        prelude: Some(("/__oxreact/prelude.js", script)),
        native_modules: &names,
        developer_hooks: true,
        features: ["codec-x".to_string()].into(),
    };
    let plan = |opts: &PlanInputs<'_>| {
        analyze_with_inputs(dir.path(), "index.html", true, opts, None).unwrap()
    };
    let report = plan(&inputs);
    assert_eq!(report["edges"][0]["kind"], "prelude");
    assert_eq!(report["modules"][0]["id"], "/__oxreact/prelude.js");
    assert!(has_edge(
        &report,
        "/__oxreact/prelude.js",
        "/__oxreact/helper.js",
        "lazy"
    ));
    for name in [
        "preloads",
        "native:editor",
        "native:files",
        "codec-x",
        "developer-tools",
        "events",
    ] {
        assert!(report["reasons"][name].is_array(), "{name}");
    }
    assert!(
        report["reasons"]["native"]
            .to_string()
            .contains("native API lookup")
    );
    assert!(!report.to_string().contains("private-content"));
    assert!(!dir.path().join("__oxreact/prelude.js").exists());
    for changed in [
        PlanInputs {
            developer_hooks: false,
            ..inputs.clone()
        },
        PlanInputs {
            native_modules: &names[..1],
            ..inputs.clone()
        },
        PlanInputs {
            features: Default::default(),
            ..inputs.clone()
        },
        PlanInputs {
            prelude: Some(("/__oxreact/prelude.js", b"import('./helper.js')")),
            ..inputs.clone()
        },
    ] {
        let other = plan(&changed);
        assert_ne!(other["cacheKey"], report["cacheKey"]);
        assert_eq!(other["inputSha256"], report["inputSha256"]);
    }
    for path in [
        "/main.js",
        "../bad.js",
        "/x/../main.js",
        "//host/out.js",
        "/__oxreact_aot/p.js",
        "/foo.js?key=1",
    ] {
        let bad = PlanInputs {
            prelude: Some((path, script)),
            ..Default::default()
        };
        assert!(
            analyze_with_inputs(dir.path(), "index.html", false, &bad, None).is_err(),
            "{path}"
        );
    }
    let dup = ["m".to_owned(), "m".to_owned()];
    assert!(
        analyze_with_inputs(
            dir.path(),
            "index.html",
            false,
            &PlanInputs {
                native_modules: &dup,
                ..Default::default()
            },
            None
        )
        .is_err()
    );
    let bad = PlanInputs {
        prelude: Some(("/pre.js", b"eval(data)")),
        ..Default::default()
    };
    assert!(
        analyze_with_inputs(dir.path(), "index.html", true, &bad, None)
            .unwrap_err()
            .contains("/index.html -> /pre.js")
    );
}

#[test]
fn document_scoped_module_visits_keep_frame_worker_resolution_and_cycles() {
    let dir = web(&[
        (
            "index.html",
            r#"<iframe src="a/doc.html"></iframe><iframe src="b/doc.html"></iframe><iframe></iframe>"#,
        ),
        (
            "a/doc.html",
            "<script type=module src=/shared.js></script><iframe src='../index.html'></iframe>",
        ),
        ("b/doc.html", "<script type=module src=/shared.js></script>"),
        ("shared.js", "new Worker('./w.js'); import('./module.js')"),
        ("a/w.js", ""),
        ("b/w.js", ""),
        ("module.js", ""),
    ]);
    let report = analyze(dir.path(), "index.html", true).unwrap();
    assert_eq!(report["documents"].as_array().unwrap().len(), 3);
    assert!(has_edge(&report, "/index.html", "about:blank", "frame"));
    for prefix in ["a", "b"] {
        let realm = format!("/{prefix}/doc.html");
        let worker = format!("/{prefix}/w.js");
        assert!(
            report["edges"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["realm"] == realm && e["to"] == worker)
        );
    }
    assert!(has_edge(&report, "/shared.js", "/module.js", "lazy"));
}

#[test]
fn decoded_srcdoc_and_dynamic_jsx_keep_known_children_and_unknown_diagnostics() {
    let dir = web(&[
        (
            "index.html",
            r#"<base href="/site/"><iframe srcdoc="&lt;script type=module&gt;import './inline.js'&lt;/script&gt;"></iframe><script type=module src="/assets/main.js"></script>"#,
        ),
        (
            "assets/main.js",
            r#"r.jsx("iframe", {srcDoc:proof ? generate() : void 0, src:show?'child.html':void 0});
        const child = document.createElement('iframe'); child.setAttribute('src','alternate.html');"#,
        ),
        ("site/child.html", "<script src='child.js'></script>"),
        ("site/alternate.html", ""),
        ("site/inline.js", ""),
        ("site/child.js", ""),
    ]);
    let report = analyze(dir.path(), "index.html", false).unwrap();
    assert!(has_edge(
        &report,
        "/assets/main.js",
        "/site/child.html",
        "frame"
    ));
    assert!(has_edge(
        &report,
        "/assets/main.js",
        "/site/alternate.html",
        "frame"
    ));
    assert!(has_edge(
        &report,
        "/site/child.html",
        "/site/child.js",
        "classic"
    ));
    assert!(
        report["modules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == "/site/inline.js")
    );
    assert!(
        report["diagnostics"]
            .to_string()
            .contains("dynamic frame srcdoc")
    );
}

#[test]
fn preload_modes_do_not_hide_execution_edges() {
    let dir = web(&[
        (
            "index.html",
            r#"<link rel="PRELOAD" as="SCRIPT" href="legacy.js"><link rel="modulepreload" href="entry.mjs">
        <script src="legacy.js"></script><script type="module" src="entry.mjs"></script>"#,
        ),
        ("legacy.js", "with (settings) { body() }"),
        ("entry.mjs", "import './chunk.js'"),
        ("chunk.js", ""),
    ]);
    let plan = analyze(dir.path(), "index.html", true).unwrap();
    for kind in ["scriptPreload", "classic"] {
        assert!(has_edge(&plan, "/index.html", "/legacy.js", kind));
    }
    for kind in ["preload", "module"] {
        assert!(has_edge(&plan, "/index.html", "/entry.mjs", kind));
    }
    assert!(has_edge(&plan, "/entry.mjs", "/chunk.js", "import"));
    assert_eq!(plan["modules"].as_array().unwrap().len(), 3);
}

#[test]
fn rejects_invalid_loader_inputs_without_exposing_query_or_external_contents() {
    let dir = web(&[
        (
            "index.html",
            "<script type=module src='/entry.js'></script>",
        ),
        ("lib/file.js", ""),
        ("__oxreact_aot/forbidden.js", ""),
        ("resource.json", "{}"),
    ]);
    for js in [
        "import './lib%2ffile.js'",
        "import('./lib%5Cfile.js')",
        "import('./__oxreact_aot/forbidden.js')",
        "import('./resource.json')",
        "import('./lib/file.js', {with:{type:'json'}})",
        "import './resource.json' with {type:'json'}",
        "import('blob:http://oxreact.invalid/lib/file.js')",
        "import('https://host/private-token')",
        "import('/absent.js?token=private-token')",
        "const code='private-token'; setTimeout(code, 1)",
    ] {
        fs::write(dir.path().join("entry.js"), js).unwrap();
        let err = analyze(dir.path(), "index.html", true).unwrap_err();
        assert!(
            err.contains("/entry.js:1:") && !err.contains("private-token"),
            "{js} {err}"
        );
        let report = analyze(dir.path(), "index.html", false).unwrap();
        assert!(!report.to_string().contains("private-token"));
    }
}

#[test]
fn html_script_href_cannot_hide_inline_code_and_svg_href_is_followed() {
    let dir = web(&[
        (
            "index.html",
            r#"<svg><script href="loaded.js"></script></svg><script href="ignored.js">eval(input)</script>"#,
        ),
        ("loaded.js", ""),
        ("ignored.js", ""),
    ]);
    let report = analyze(dir.path(), "index.html", false).unwrap();
    assert!(has_edge(&report, "/index.html", "/loaded.js", "classic"));
    assert!(!has_edge(&report, "/index.html", "/ignored.js", "classic"));
    assert!(
        analyze(dir.path(), "index.html", true)
            .unwrap_err()
            .contains("eval")
    );
}

#[test]
fn shared_srcdoc_inherits_each_parent_base_and_recursion_is_bounded() {
    let dir = web(&[
        (
            "index.html",
            "<iframe src='a/page.html'></iframe><iframe src='b/page.html'></iframe>",
        ),
        ("a/page.html", "<script src='/shared.js'></script>"),
        ("b/page.html", "<script src='/shared.js'></script>"),
        (
            "shared.js",
            r#"child.srcdoc = '<script src="local.js"></script>'"#,
        ),
        ("a/local.js", ""),
        ("b/local.js", ""),
    ]);
    let report = analyze(dir.path(), "index.html", false).unwrap();
    assert_eq!(report["unlinkedChunks"]["files"], json!([]));
    assert_eq!(report["documents"].as_array().unwrap().len(), 5);

    fs::write(
        dir.path().join("shared.js"),
        r#"child.srcdoc = '<base href="sub/"><script src="/shared.js"></script>'"#,
    )
    .unwrap();
    let report = analyze(dir.path(), "index.html", false).unwrap();
    assert!(
        report["diagnostics"]
            .to_string()
            .contains("frame srcdoc nesting limit")
    );
    assert!(report["documents"].as_array().unwrap().len() < 100);
}

#[test]
fn explicit_module_urls_preserve_import_and_frame_bases_and_reject_shadowed_url() {
    let dir = web(&[
        (
            "index.html",
            "<script type=module src=/js/main.js></script>",
        ),
        (
            "js/main.js",
            r#"
          import(new URL(route ? "lazy.js" : "fallback.js", import.meta.url).href);
          const child = document.createElement("iframe");
          child.src = new URL("frame.html", import.meta.url);
        "#,
        ),
        ("js/lazy.js", ""),
        ("js/fallback.js", ""),
        ("js/frame.html", ""),
    ]);
    let report = analyze(dir.path(), "index.html", true).unwrap();
    assert!(has_edge(&report, "/js/main.js", "/js/lazy.js", "lazy"));
    assert!(has_edge(&report, "/js/main.js", "/js/fallback.js", "lazy"));
    assert!(has_edge(&report, "/js/main.js", "/js/frame.html", "frame"));
    fs::write(
        dir.path().join("js/main.js"),
        "function load(URL){ return import(new URL('lazy.js', import.meta.url)); }",
    )
    .unwrap();
    assert!(
        analyze(dir.path(), "index.html", true)
            .unwrap_err()
            .contains("dynamic import")
    );
}
