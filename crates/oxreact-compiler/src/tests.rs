// SPDX-License-Identifier: MIT

use super::*;
use tempfile::TempDir;

fn fixture(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, body) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

fn js(source: &str) -> TempDir {
    fixture(&[
        ("index.html", "<script type=module src=/app.js></script>"),
        ("app.js", source),
    ])
}

#[test]
fn discovers_lazy_registry_cycles_workers_and_frames() {
    let dir = fixture(&[
        (
            "index.html",
            r#"
          <!-- <script src="missing.js"></script> -->
          <template><script src="inert.js"></script></template>
          <script type="application/json">{"not":"JS"}</script>
          <base href="/assets/">
          <link rel="modulepreload" href="preloaded.js">
          <script TYPE=MODULE src="main.js"></script>
          <iframe src="/nested/frame.html"></iframe>"#,
        ),
        ("assets/preloaded.js", "export const version = 1;"),
        (
            "assets/main.js",
            r#"
          import './cycle.js';
          export { x } from "./exports.js";
          const routes = { editor: () => import('./deep/lazy.js'), list: () => import(`./list.js`) };
          export const choose = flag => import(flag ? './light.js' : './dark.js');
          const s = "eval() new Worker('fake.js')"; // import(data)
        "#,
        ),
        ("assets/cycle.js", "export * from './main.js'"),
        ("assets/exports.js", "export const x = 3;"),
        (
            "assets/deep/lazy.js",
            r#"new Worker(new URL("work.js", import.meta.url), {type:"module"});
            new SharedWorker("shared.js");"#,
        ),
        ("assets/deep/work.js", "import './worker-lib.js'"),
        ("assets/deep/worker-lib.js", "postMessage(1)"),
        ("assets/shared.js", "importScripts('./common.js');"),
        ("assets/common.js", "self.onmessage = () => {};"),
        ("assets/list.js", ""),
        ("assets/light.js", ""),
        ("assets/dark.js", ""),
        (
            "nested/frame.html",
            "<script type=module>import './frame.js'</script>",
        ),
        ("nested/frame.js", "new Worker('side.js')"),
        ("nested/side.js", ""),
    ]);
    let plan = analyze(dir.path(), "index.html", true).unwrap();
    let modules = plan["modules"].as_array().unwrap();
    assert_eq!(modules.len(), 15, "{modules:?}");
    for id in [
        "/assets/main.js",
        "/assets/deep/worker-lib.js",
        "/assets/common.js",
        "/nested/side.js",
        "/assets/light.js",
        "/assets/dark.js",
    ] {
        assert_eq!(modules.iter().filter(|m| m["id"] == id).count(), 1);
    }
    let edges = plan["edges"].as_array().unwrap();
    assert_eq!(edges.iter().filter(|e| e["kind"] == "lazy").count(), 4);
    assert!(
        edges
            .iter()
            .any(|e| e["from"] == "/assets/cycle.js" && e["to"] == "/assets/main.js")
    );
    assert_eq!(plan["diagnostics"], json!([]));
}

#[test]
fn reports_first_unresolved_operation_with_its_chain() {
    let dir = fixture(&[
        ("index.html", "<script type=module src='app.js'></script>"),
        ("app.js", "if (loggedIn) import('./lazy.js');"),
        ("lazy.js", "new Worker('/worker.js');"),
        (
            "worker.js",
            "// generated at runtime\n  (0,eval)(message.data)",
        ),
    ]);
    let err = analyze(dir.path(), "index.html", true).unwrap_err();
    assert!(
        err.contains("/index.html -> /app.js -> /lazy.js -> /worker.js"),
        "{err}"
    );
    assert!(
        err.contains("eval") && err.contains("/worker.js:2:6"),
        "{err}"
    );
    let report = analyze(dir.path(), "index.html", false).unwrap();
    assert_eq!(report["diagnostics"][0]["location"]["line"], 2);
    assert_eq!(report["diagnostics"][0]["fallback"], "compatibility");
    assert_eq!(report["runtime"]["parserRequired"], true);
}

#[test]
fn strict_rejects_unsupported_execution_without_echoing_payloads() {
    for (source, reason) in [
        ("import(route)", "dynamic import"),
        ("new Worker(path)", "worker"),
        ("window['eval'](x)", "eval"),
        ("const run = Function; run(data)", "Function"),
        ("new Function('payload')", "Function"),
        ("(()=>{}).constructor('payload')()", "constructor"),
        ("document.createElement('script')", "script element"),
        ("document.write(html)", "document.write"),
        ("setTimeout('payload',1)", "timer"),
        (
            "import('https://user:payload@host/app.js?key=payload')",
            "external",
        ),
        ("import('data:text/javascript,payload')", "external"),
        ("import('missing')", "bare"),
        ("import('./%2e%2e/missing.js')", "missing"),
        ("export const broken = ;", "invalid JavaScript"),
    ] {
        let dir = js(source);
        let err = analyze(dir.path(), "index.html", true).unwrap_err();
        assert!(
            err.contains(reason) && !err.contains("payload"),
            "{source}: {err}"
        );
        assert!(
            !analyze(dir.path(), "index.html", false).unwrap()["diagnostics"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn handles_inline_locations_and_external_html_inputs() {
    let dir = fixture(&[(
        "index.html",
        "<!doctype html>\n<script type=module>\n   import(unknown)\n</script>",
    )]);
    let err = analyze(dir.path(), "index.html", true).unwrap_err();
    assert!(err.contains("/index.html:3:4"), "{err}");
    for markup in [
        "<script src='//cdn.invalid/script.js?token=private'></script>",
        "<iframe srcdoc='<script>x()</script>'></iframe>",
        "<img onerror='private()'>",
        "<script type=importmap>{}</script>",
    ] {
        fs::write(dir.path().join("index.html"), markup).unwrap();
        let err = analyze(dir.path(), "index.html", true).unwrap_err();
        assert!(!err.contains("private"));
    }
}

#[test]
fn retains_observable_features_and_records_every_dependency() {
    let dir = js("if ('clipboard' in navigator) show(); const x = window[key]; Reflect.ownKeys(x)");
    let report = analyze(dir.path(), "index.html", false).unwrap();
    let reasons = &report["reasons"];
    for capability in report["capabilities"].as_array().unwrap() {
        assert!(
            !reasons[capability.as_str().unwrap()]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    assert!(
        reasons["web-platform"]
            .to_string()
            .contains("computed global")
    );
    assert!(
        reasons["web-platform"]
            .to_string()
            .contains("reflective enumeration")
    );
    assert!(
        reasons["clipboard"]
            .to_string()
            .contains("feature detection")
    );
    assert!(reasons["files"].to_string().contains("clipboard"));
    for cap in [
        "workers",
        "parser",
        "canvas",
        "native",
        "layout",
        "text",
        "gpu",
        "accessibility",
    ] {
        assert!(reasons[cap].is_array(), "{cap}");
    }
}

#[test]
fn deterministic_read_only_and_sensitive_to_final_bytes() {
    let first = js("let answer = 6 * 7;");
    let second = js("let answer = 6 * 7;");
    let mut a = analyze(first.path(), "index.html", false).unwrap();
    let mut b = analyze(second.path(), "/index.html", false).unwrap();
    for report in [&mut a, &mut b] {
        assert!(
            report
                .as_object_mut()
                .unwrap()
                .remove("timingsUs")
                .is_some()
        );
        assert_eq!(report["precalculation"]["rewrites"], 0);
        assert_eq!(report["sizes"]["emittedBytes"], 0);
        assert_eq!(
            report["files"]["/app.js"]["sha256"],
            digest(b"let answer = 6 * 7;")
        );
    }
    assert_eq!(a, b);
    assert_eq!(fs::read_dir(first.path()).unwrap().count(), 2);
    assert_eq!(
        fs::read(first.path().join("app.js")).unwrap(),
        b"let answer = 6 * 7;"
    );
    assert_ne!(
        a["cacheKey"],
        analyze(first.path(), "index.html", true).unwrap()["cacheKey"]
    );
    fs::write(second.path().join("theme.css"), "body {}").unwrap();
    let c = analyze(second.path(), "index.html", false).unwrap();
    assert_ne!(a["cacheKey"], c["cacheKey"]);
    assert_eq!(c["sizes"]["sections"]["css"], 7);
    assert!(analyze(first.path(), "../index.html", true).is_err());
}

#[cfg(unix)]
#[test]
fn rejects_symlinks_before_opening_them() {
    let dir = js("import './out.js'");
    std::os::unix::fs::symlink("../absent", dir.path().join("out.js")).unwrap();
    assert!(
        analyze(dir.path(), "index.html", false)
            .unwrap_err()
            .contains("symlink")
    );
}

#[test]
fn selects_only_verified_supersets_and_keys_the_runtime() {
    let dir = js("window[key]()");
    let plan = analyze(dir.path(), "index.html", false).unwrap();
    assert_eq!(plan["runtime"]["selected"], Value::Null);
    let required: BTreeSet<_> = plan["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let identity = RuntimeIdentity {
        target: "aarch64-apple-darwin".into(),
        toolchain: "rustc 1.98.1".into(),
        revision: "abcdef".into(),
        engine: "quickjs-ng+build-id".into(),
        abi: "1".into(),
        native_modules: BTreeMap::from([("app".into(), digest(b"app"))]),
    };
    let compact = Variant {
        id: "compact".into(),
        bytes: 50,
        verified_v8_free: true,
        capabilities: required.clone(),
        sha256: digest(b"compact"),
        identity: identity.clone(),
    };
    let image = Variant {
        bytes: 7,
        ..compact.clone()
    };
    image
        .verify_image(b"compact", &identity, &required)
        .unwrap();
    assert!(
        image
            .verify_image(b"changed", &identity, &required)
            .is_err()
    );
    assert!(
        image
            .verify_image(b"compact", &identity, &BTreeSet::new())
            .is_err()
    );
    let mut full = Variant {
        id: "full".into(),
        bytes: 70,
        sha256: digest(b"full"),
        ..compact.clone()
    };
    full.capabilities.insert("extras".to_string());
    let mut missing = Variant {
        id: "missing".into(),
        sha256: digest(b"other"),
        bytes: 5,
        ..compact.clone()
    };
    missing.capabilities.remove("workers");
    let unaudited = Variant {
        verified_v8_free: false,
        bytes: 1,
        ..compact.clone()
    };
    let mut wrong = Variant {
        bytes: 2,
        ..compact.clone()
    };
    wrong.identity.target = "x86_64-unknown-linux-gnu".into();
    let mut catalog = vec![missing, unaudited, wrong];
    let select = |variants: &[Variant]| {
        analyze_with_catalog(dir.path(), "index.html", false, Some((&identity, variants)))
    };
    assert!(select(&catalog).unwrap_err().contains("workers"));
    catalog.extend([full, compact.clone()]);
    let selected = select(&catalog).unwrap();
    assert_eq!(selected["runtime"]["selected"], "compact");
    assert_eq!(selected["runtime"]["verified"], false);
    assert_eq!(selected["runtime"]["cacheKey"], compact.cache_key());
    assert_ne!(selected["cacheKey"], plan["cacheKey"]);
    catalog.last_mut().unwrap().bytes = 70;
    assert_eq!(select(&catalog).unwrap()["runtime"]["selected"], "full");

    for field in 0..8 {
        let mut different = compact.clone();
        match field {
            0 => different.identity.abi.push('2'),
            1 => different.identity.engine.push('2'),
            2 => different.identity.revision.push('2'),
            3 => different.identity.target.push('2'),
            4 => different.identity.toolchain.push('2'),
            5 => different.identity.native_modules.clear(),
            6 => different.capabilities.clear(),
            _ => different.sha256 = digest(b"changed"),
        }
        assert_ne!(different.cache_key(), compact.cache_key());
    }
}

#[test]
fn reports_query_distinct_modules_and_keeps_unknown_chunks() {
    let dir = fixture(&[
        (
            "index.html",
            r#"<script type=module src="app.js"></script>"#,
        ),
        (
            "app.js",
            r#"import "./a%20b.js?key=private-one"; import("./a%20b.js?key=private-two");"#,
        ),
        ("a b.js", "export const value = 1;"),
        ("unknown.js", "eval(userPayload)"),
    ]);
    let plan = analyze(dir.path(), "./index.html", true).unwrap();
    let modules = plan["modules"].as_array().unwrap();
    assert_eq!(modules.len(), 3);
    assert_ne!(modules[1]["id"], modules[2]["id"]);
    assert_eq!(modules[1]["sha256"], modules[2]["sha256"]);
    assert_eq!(plan["unlinkedChunks"]["files"], json!(["/unknown.js"]));
    assert!(!plan.to_string().contains("private-"));
}

#[test]
fn tracks_inline_scripts_on_the_same_line_and_after_crlf() {
    let markup =
        "<script type=application/json>1</script><script>1</script><script>eval(x)</script>";
    let dir = fixture(&[("index.html", markup)]);
    let plan = analyze(dir.path(), "index.html", false).unwrap();
    assert_eq!(
        plan["diagnostics"][0]["location"]["byte"],
        markup.find("eval").unwrap()
    );
    fs::write(
        dir.path().join("index.html"),
        "<script>\r\n  eval(x)\r\n</script>",
    )
    .unwrap();
    let plan = analyze(dir.path(), "index.html", false).unwrap();
    assert_eq!(plan["diagnostics"][0]["location"]["line"], 2);
    assert_eq!(plan["diagnostics"][0]["location"]["column"], 3);
    assert_eq!(plan["diagnostics"][0]["location"]["byte"], 12);
    let dir = js("let n=1;\r// comment\u{2028}eval(data)");
    let err = analyze(dir.path(), "index.html", true).unwrap_err();
    assert!(err.contains("/app.js:3:1"), "{err}");
}

#[test]
fn constant_urls_must_be_unique_and_immutable() {
    let dir = fixture(&[
        (
            "index.html",
            "<script type=module src='/assets/main.js'></script>",
        ),
        (
            "assets/main.js",
            r#"
          const route = "./page.js", worker = "./worker.js";
          const load = () => import(route);
          new Worker(new URL(worker, import.meta.url).href);
        "#,
        ),
        ("assets/page.js", ""),
        ("assets/worker.js", ""),
    ]);
    let report = analyze(dir.path(), "index.html", true).unwrap();
    assert_eq!(report["modules"].as_array().unwrap().len(), 3);
    for js in [
        "let path = './page.js'; path = user; import(path);",
        "const path = './page.js'; function load(path){ return import(path) }",
        "const path = {a:'./page.js'}; import(path[key]);",
    ] {
        fs::write(dir.path().join("assets/main.js"), js).unwrap();
        assert!(
            analyze(dir.path(), "index.html", true)
                .unwrap_err()
                .contains("dynamic import")
        );
    }
}

#[test]
fn reports_closed_expressions_without_disclosing_literals_or_rewriting() {
    let source = "const privateName = 'sensitive-' + 'value'; console.log(privateName, 2 * 21, window.location);";
    let dir = js(source);
    let plan = analyze(dir.path(), "index.html", false).unwrap();
    let pass = &plan["precalculation"];
    assert_eq!(pass["mode"], "report-only");
    assert_eq!(pass["rewrites"], 0);
    let module = &pass["modules"]["/app.js"];
    assert_eq!(module["parsed"], true);
    assert!(module["folds"].as_u64().unwrap() > 0);
    assert!(module["dynamic"]["total"].as_u64().unwrap() > 0);
    assert!(!plan.to_string().contains("sensitive-"));
    assert!(!plan.to_string().contains("privateName"));
    assert_eq!(
        fs::read_to_string(dir.path().join("app.js")).unwrap(),
        source
    );
}
