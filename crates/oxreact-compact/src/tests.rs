// SPDX-License-Identifier: MIT
//! In-process traces. No window, display server or GPU required.
use super::CompactDocument;
use oxreact_assets::Pack;
use oxreact_cli::{
    html::compile_html_to_document_bin,
    pack::{MimeSpec, PackBuilder},
};
use oxreact_types::{Point, pack::DOCUMENT_PATH};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, process::Command, sync::Arc};

fn open(dir: &Path, bytecode: bool) -> Result<CompactDocument, String> {
    fn add(builder: &mut PackBuilder, root: &Path, dir: &Path) {
        for entry in fs::read_dir(dir).unwrap() {
            let file = entry.unwrap().path();
            if file.is_dir() {
                add(builder, root, &file);
            } else {
                let name = file
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/");
                builder
                    .add_entry(
                        format!("/{name}"),
                        MimeSpec::from_path(&file),
                        fs::read(&file).unwrap(),
                    )
                    .unwrap();
            }
        }
    }
    let html = fs::read_to_string(dir.join("index.html")).unwrap();
    let mut builder = PackBuilder::new();
    let binary = MimeSpec::from_mime("application/octet-stream");
    let initial = compile_html_to_document_bin(&html, "/index.html").unwrap();
    builder
        .add_entry(DOCUMENT_PATH, binary.clone(), initial.bytes)
        .unwrap();
    add(&mut builder, dir, dir);
    if bytecode {
        for (name, bytes) in oxreact_bytecode::precompile(dir, "index.html").unwrap() {
            builder.add_entry(name, binary.clone(), bytes).unwrap();
        }
    }
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&builder.build_v2().unwrap()).unwrap();
    let pack = Pack::open_file(file).unwrap();
    CompactDocument::open(Arc::new(pack), 800, 600, 1.0)
}

fn fixture(html: &str, sources: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("index.html"), html).unwrap();
    for (path, source) in sources {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
    dir
}

fn read(doc: &CompactDocument, expr: &str) -> Value {
    let encoded = doc.eval(&format!("JSON.stringify(\n{expr}\n)")).unwrap();
    serde_json::from_str(&encoded).unwrap()
}

#[test]
fn module_graph_and_async_startup() {
    let dir = fixture(
        r#"<!doctype html>
        <script>implicitGlobal = [1]; Promise.resolve().then(()=>implicitGlobal.push(2))</script>
        <script type="module" src="/app/main.js"></script>
        <script type="module">implicitGlobal.push(6)</script>"#,
        &[
            (
                "app/main.js",
                r#"import { n, increment } from "./count.js";
            export function initial(){return 2}
            increment(); implicitGlobal.push(n);
            await new Promise(r=>setTimeout(r,0));
            const lazy = await import('../lazy.js');
            implicitGlobal.push(lazy.value, ++globalThis.runs);
            globalThis.originURL = import.meta.url;
            await import('./../lazy.js');"#,
            ),
            (
                "app/count.js",
                "import { initial } from './main.js'; export let n=initial(); export function increment(){n++}",
            ),
            ("lazy.js", "globalThis.runs=4; export const value=4;"),
        ],
    );
    for compiled in [false, true] {
        let doc = open(dir.path(), compiled).unwrap();
        doc.frame().unwrap();
        assert_eq!(
            read(
                &doc,
                "[implicitGlobal, runs, originURL, document.readyState]"
            ),
            json!([
                [1, 2, 3, 4, 5, 6],
                5,
                "http://oxreact.invalid/app/main.js",
                "complete"
            ])
        );
        doc.shutdown().unwrap();
    }
}

#[test]
fn denied_imports_reject_and_exceptions_keep_stacks() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(r#"globalThis.denied = [];
        for (const name of ["nonexistent","./missing.js","https://example.org/a.js","oxreact-runtime:///index.js","/a%2fb.js","/__oxreact_aot/hidden.js"])
           import(name).catch(()=>denied.push(name));"#).unwrap();
    assert_eq!(doc.eval("denied.length").unwrap(), "6");
    let error = doc
        .eval("function broken(){throw Error('oops')} broken()")
        .unwrap_err();
    assert!(
        error.contains("oops") && error.contains("broken"),
        "{error}"
    );
    assert!(
        doc.eval("queueMicrotask(()=>{throw Error('job error')})")
            .unwrap_err()
            .contains("job error")
    );
    assert_eq!(doc.eval("1+1").unwrap(), "2");
    doc.shutdown().unwrap();
    let broken = fixture(
        "<script type=module src='/fail.js'></script>",
        &[("fail.js", "throw Error('startup failure')")],
    );
    assert!(
        open(broken.path(), false)
            .unwrap_err()
            .contains("startup failure")
    );
}

#[test]
fn isolated_realms_tasks_rejections_and_shutdown() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    let second = open(dir.path(), false).unwrap();
    let semantics = read(&doc, include_str!("../tests/semantics.js"));
    eprintln!("QuickJS-ng semantics {semantics}");
    for name in [
        "bigint",
        "coercion",
        "eval",
        "finalization",
        "proxy",
        "regexp",
        "weakRef",
    ] {
        assert_eq!(semantics[name], true, "{name}");
    }
    doc.eval(r#"globalThis.trace=[];
      const cancelled=setTimeout(()=>trace.push(0),0); clearTimeout(cancelled);
      setTimeout(()=>{trace.push(3); queueMicrotask(()=>trace.push(4))},0);
      queueMicrotask(()=>trace.push(1)); Promise.resolve().then(()=>trace.push(2));
      requestAnimationFrame(()=>{trace.push(5); requestAnimationFrame(()=>trace.push(6))});
      const source={}; source.link=source; source.m=new Map([[source,42]]);
      const copy=structuredClone(source); if(copy===source || copy.link!==copy || copy.m.get(copy)!==42) throw Error("alias");
      globalThis.errors=[];
      addEventListener("unhandledrejection",e=>{e.preventDefault(); errors.push(e.reason)});
      addEventListener("rejectionhandled",()=>errors.push("handled"));
      Promise.reject("ignored").catch(()=>{});
      globalThis.later = Promise.reject("uncaught");"#).unwrap();
    assert_eq!(read(&doc, "trace"), json!([1, 2]));
    doc.eval("later.catch(()=>{})").unwrap();
    assert_eq!(read(&doc, "errors"), json!(["uncaught", "handled"]));
    doc.frame().unwrap();
    assert_eq!(read(&doc, "trace"), json!([1, 2, 3, 4, 5]));
    doc.frame().unwrap();
    assert_eq!(read(&doc, "trace"), json!([1, 2, 3, 4, 5, 6]));
    assert_eq!(second.eval("typeof trace").unwrap(), "undefined");
    doc.eval("setTimeout(()=>{throw Error('late callback')},0)")
        .unwrap();
    doc.shutdown().unwrap();
    second.shutdown().unwrap();
}

fn click(doc: &CompactDocument, selector: &str) {
    let position = read(
        doc,
        &format!(
            r#"(()=>{{ const r=document.querySelector('{selector}').getBoundingClientRect();
        return [r.x+r.width/2,r.y+r.height/2] }})()"#
        ),
    );
    let x = position[0].as_f64().unwrap() as f32;
    let y = position[1].as_f64().unwrap() as f32;
    let target = doc
        .bridge()
        .hit_test(Point { x, y })
        .unwrap()
        .unwrap()
        .raw();
    for (id, kind, buttons) in [(1, "pointerdown", 1), (2, "pointerup", 0)] {
        let message = json!({"id":id,"type":kind,"target":target,"related":0,"cancelable":true,
          "fields":{"x":x,"y":y,"button":0,"buttons":buttons,"pointerId":1,"pointerType":"mouse",
                    "isPrimary":true,"samples":[],"boundaryUpdate":false}});
        doc.eval(&format!(
            "__oxreact.dispatchInput({{...{message},time:performance.now()}})"
        ))
        .unwrap();
        doc.pump().unwrap();
    }
}

fn vite(project: &str) -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dist = tempfile::tempdir_in(root.join("target")).unwrap();
    assert!(
        Command::new("node")
            .current_dir(&root)
            .args([
                "scripts/with-timeout.mjs",
                "90",
                "node",
                "node_modules/vite/bin/vite.js",
                "build",
                project,
                "--outDir"
            ])
            .arg(dist.path())
            .status()
            .unwrap()
            .success()
    );
    dist
}

#[test]
fn unchanged_react_counter() {
    let dist = vite("apps/counter");
    for compiled in [false, true] {
        let doc = open(dist.path(), compiled).unwrap();
        doc.frame().unwrap();
        let snapshot = r#"[document.querySelector('[data-testid=count]').textContent,
          [...document.querySelectorAll('li')].map(i=>i.textContent),document.activeElement?.dataset?.testid]"#;
        assert_eq!(read(&doc, snapshot), json!(["0", [], null]));
        click(&doc, "[data-testid=inc]");
        click(&doc, "[data-testid=inc]");
        let changed = read(&doc, snapshot);
        assert_eq!(changed, json!(["2", ["+1 → 1", "+1 → 2"], "inc"]));
        let tree = doc.bridge().accessibility().unwrap();
        assert!(tree.nodes.iter().any(|(id, node)| Some(*id) == tree.focus
            && node.label() == Some("+1")
            && node.role() == accesskit::Role::Button));
        let geometry = read(
            &doc,
            r#"(()=>{const el=document.querySelector(".card");const w=el.getBoundingClientRect().width;
           el.style.width="407px";return [w,el.getBoundingClientRect().width]})()"#,
        );
        assert_eq!(geometry, json!([360, 407]));
        eprintln!("bytecode={compiled} clicked={changed} geometry={geometry}");
        click(&doc, "[data-testid=reset]");
        assert_eq!(read(&doc, snapshot), json!(["0", [], "reset"]));
        doc.shutdown().unwrap();
    }
}

#[test]
fn conditional_react_mount_measure_and_cleanup() {
    let dist = vite("tests/aot/traces/fixtures/conditional-counter");
    let snapshot = r#"[document.querySelector('[data-testid=count]').textContent,
        !!document.querySelector('[data-testid=below-threshold]'),
        document.querySelector('[data-testid=threshold-banner]')?.textContent,
        [...document.querySelectorAll('li')].map(i=>i.textContent)]"#;
    for compiled in [false, true] {
        let doc = open(dist.path(), compiled).unwrap();
        doc.frame().unwrap();
        assert_eq!(read(&doc, snapshot), json!(["0", true, null, []]));
        click(&doc, "[data-testid=inc]");
        click(&doc, "[data-testid=inc]");
        assert_eq!(
            read(&doc, snapshot),
            json!(["2", false, "Threshold reached: 2", ["threshold:mount"]])
        );
        click(&doc, "[data-testid=batch-inc]");
        assert_eq!(
            read(&doc, snapshot),
            json!(["4", false, "Threshold reached: 4", ["threshold:mount"]])
        );
        click(&doc, "[data-testid=grow-and-measure]");
        let measured = doc
            .eval("document.querySelector('[data-testid=geometry-readout]').textContent")
            .unwrap();
        assert!(measured.starts_with("40 -> 120 (+80px, w="), "{measured}");
        click(&doc, "[data-testid=reset]");
        let reset = read(&doc, snapshot);
        assert_eq!(
            reset,
            json!(["0", true, null, ["threshold:mount", "threshold:unmount"]])
        );
        eprintln!("bytecode={compiled} conditional={reset} geometry={measured}");
        click(&doc, "[data-testid=unmount-root]");
        assert_eq!(
            read(
                &doc,
                "[document.body.dataset.appUnmounted,document.querySelector('#root').childElementCount]"
            ),
            json!(["true", 0])
        );
        doc.shutdown().unwrap();
    }
}

#[test]
fn nested_constructor_check_preserves_custom_elements() {
    let dir = fixture(
        r#"<!doctype html><script type="module" src="/register.js"></script>"#,
        &[(
            "register.js",
            r#"class Registered extends HTMLElement {
            connectedCallback() { this.textContent = "connected"; }
        }
        customElements.define("registered-tag", Registered);
        document.body.appendChild(document.createElement("registered-tag"));
        try { customElements.define("arrow-tag", () => ({})) }
        catch (error) { globalThis.invalidRejected = error instanceof TypeError; }"#,
        )],
    );
    for compiled in [false, true] {
        let doc = open(dir.path(), compiled).unwrap();
        assert_eq!(
            read(
                &doc,
                "[document.querySelector('registered-tag').textContent,invalidRejected]"
            ),
            json!(["connected", true])
        );
        doc.shutdown().unwrap();
    }
}

#[test]
fn posted_continuation_runs_after_nested_jobs_before_next_task() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"globalThis.order = [];
        __oxreact.postTask(() => {
            order.push("request");
            Promise.resolve().then(() => queueMicrotask(() => order.push("nested")));
        }, () => {
            order.push("advance");
            queueMicrotask(() => order.push("committed"));
        });
        __oxreact.postTask(() => order.push("next"));"#,
    )
    .unwrap();
    assert_eq!(read(&doc, "order"), json!([]));
    doc.pump().unwrap();
    assert_eq!(
        read(&doc, "order"),
        json!(["request", "nested", "advance", "committed", "next"])
    );
    doc.shutdown().unwrap();
}

#[test]
fn legacy_regexp_captures_are_snapshots() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    assert_eq!(
        read(
            &doc,
            r#"(() => {
          const matched = "M 123".match(/^([a-zA-Z])/);
          matched[1] = "changed";
          const token = RegExp.$1;
          const length = RegExp.$1.length;
          /(1)(2)(x)?/.test("M 123");
          /no/.exec("M 123");
          return [token, length, RegExp.$1, RegExp.$2, RegExp.$3, RegExp.lastMatch,
            RegExp.lastParen, RegExp.leftContext, RegExp.rightContext, RegExp.input];
        })()"#
        ),
        json!(["M", 1, "1", "2", "", "12", "", "M ", "3", "M 123"])
    );
    doc.shutdown().unwrap();
}

#[test]
fn locale_decimal_grouping_and_rounding() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    assert_eq!(
        read(
            &doc,
            r#"(() => {
          const formatter = Intl.NumberFormat("de-de", {maximumFractionDigits: 2});
          let unsupported;
          try { new Intl.NumberFormat("en-US", {style: "currency", currency: "USD"}); }
          catch(e) { unsupported = e instanceof RangeError; }
          return [formatter.resolvedOptions().locale, formatter.format(-1234.235),
            (10000).toLocaleString("en-US"), (9007199254740993n).toLocaleString("en-US"),
            new Intl.NumberFormat("en-US", { minimumFractionDigits: 2 }).format(-0),
            new Intl.NumberFormat().format(42), unsupported];
        })()"#
        ),
        json!([
            "de-DE",
            "-1.234,24",
            "10,000",
            "9,007,199,254,740,993",
            "-0.00",
            "42",
            true
        ])
    );
    doc.shutdown().unwrap();
}

#[test]
fn indexed_db_request_microtasks_can_extend_transaction() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    doc.eval(
        r#"globalThis.phases = [];
      const request = indexedDB.open("transactions", 1);
      request.onupgradeneeded = () => request.result.createObjectStore("values");
      request.onsuccess = () => {
        const db = request.result;
        const tx = db.transaction("values", "readwrite");
        const values = tx.objectStore("values");
        values.put("first", 1).onsuccess = () => Promise.resolve().then(() => {
          phases.push("promise");
          values.put("second", 2).onsuccess = () => phases.push("saved");
        });
        tx.oncomplete = () => {
          phases.push("complete");
          const read = db.transaction("values").objectStore("values").get(2);
          read.onsuccess = () => { phases.push(read.result); db.close(); };
        };
      };"#,
    )
    .unwrap();
    doc.pump().unwrap();
    doc.frame().unwrap();
    assert_eq!(
        read(&doc, "phases"),
        json!(["promise", "saved", "complete", "second"])
    );
    doc.shutdown().unwrap();
}

#[test]
fn reporting_listener_failures_preserves_dispatch_and_the_original_exception() {
    let dir = fixture("<!doctype html>", &[]);
    let doc = open(dir.path(), false).unwrap();
    let observed = read(
        &doc,
        r#"(() => {
        let observed, next = false, receiver;
        const original = new TypeError("listener");
        const target = new EventTarget();
        window.addEventListener("error", event => { observed = event.error; });
        console.error = () => { throw new Error("logging failure"); };
        target.addEventListener("go", function () { receiver = this; throw original; });
        target.addEventListener("go", () => { next = true; });
        const ok = target.dispatchEvent(new Event("go"));
        const stack = original.stack;
        original.stack = "edited";
        return [ok, observed === original, receiver === target, next,
                stack.startsWith("TypeError: listener\n"), original.stack];
    })()"#,
    );
    assert_eq!(observed, json!([true, true, true, true, true, "edited"]));
    doc.shutdown().unwrap();
}
